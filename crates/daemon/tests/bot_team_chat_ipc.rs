//! Team chat IPC: mention routing, the turn budget, Stop, restart, message
//! idempotency, and the owner-only rule.

#![cfg(unix)]

mod common;

use common::{Client, Daemon, TempDir, TestServer};
use daemon::paths::Paths;
use protocol::PROTOCOL_VERSION;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn fixture() -> std::path::PathBuf {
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

async fn bot(client: &mut Client, home: &TempDir, name: &str, env: &str) -> String {
    let command = format!(
        "FAKE_ACP_CASE=team_chat FAKE_ACP_NAME={name} FAKE_ACP_LOG='{}' {env} python3 '{}'",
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
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn role(bot_id: &str) -> Value {
    json!({"bot_id": bot_id, "name":"unused", "guidance":""})
}

fn member(bot_id: &str, role: &str) -> Value {
    json!({"bot_id": bot_id, "name":"unused", "role":role})
}

async fn save_team(
    client: &mut Client,
    name: &str,
    members: &[(&str, &str)],
    lead: &str,
    dev: Option<&str>,
    qa: Option<&str>,
) -> Value {
    let members: Vec<Value> = members
        .iter()
        .map(|(bot_id, role_name)| member(bot_id, role_name))
        .collect();
    let empty = || json!({"bot_id":"", "name":"", "guidance":""});
    result(
        client,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "name":name,
                "roles": {
                    "pm": role(lead),
                    "dev": dev.map(role).unwrap_or_else(empty),
                    "qa": qa.map(role).unwrap_or_else(empty),
                },
                "members": members,
            }
        }),
    )
    .await
}

async fn post(
    client: &mut Client,
    team_id: &str,
    thread_id: Option<&str>,
    message_id: &str,
    text: &str,
) -> Value {
    client
        .request(json!({
            "type":"bot.team_thread.post", "team_id":team_id, "thread_id":thread_id,
            "message_id":message_id, "text":text
        }))
        .await
}

async fn open(client: &mut Client, thread_id: &str) -> Value {
    result(
        client,
        json!({"type":"bot.team_thread.open","thread_id":thread_id}),
    )
    .await
}

fn posts(detail: &Value) -> Vec<Value> {
    detail["posts"].as_array().unwrap().clone()
}

fn of_kind(detail: &Value, kind: &str) -> Vec<Value> {
    posts(detail)
        .into_iter()
        .filter(|post| post["kind"] == kind)
        .collect()
}

fn settled(detail: &Value) -> bool {
    !posts(detail).iter().any(|post| post["status"] == "running")
}

fn texts(posts: &[Value]) -> String {
    posts
        .iter()
        .map(|post| post["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn wait_posts(
    client: &mut Client,
    thread_id: &str,
    seconds: u64,
    mut done: impl FnMut(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(seconds), async {
        let mut last = Value::Null;
        for _ in 0..(seconds * 25) {
            last = open(client, thread_id).await;
            if done(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("posts never settled: {last}");
    })
    .await
    .unwrap()
}

fn log_has_prompt(home: &TempDir, name: &str) -> bool {
    fs::read_to_string(home.path().join(format!("{name}.log")))
        .unwrap_or_default()
        .contains("\"event\": \"prompt\"")
}

fn prompt_count(home: &TempDir, name: &str) -> usize {
    fs::read_to_string(home.path().join(format!("{name}.log")))
        .unwrap_or_default()
        .matches("\"event\": \"prompt\"")
        .count()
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

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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

fn repo(home: &TempDir) -> (String, std::path::PathBuf) {
    repo_named(home, "project")
}

fn repo_named(home: &TempDir, name: &str) -> (String, std::path::PathBuf) {
    let root = home.path().join(name);
    fs::create_dir(&root).unwrap();
    fs::write(root.join("checkout.txt"), "72\n").unwrap();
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

// A PM, Dev or QA bot for the pipeline fixture.
async fn run_bot(client: &mut Client, home: &TempDir, role: &str) -> String {
    let command = format!(
        "FAKE_ACP_CASE=team_{role} FAKE_ACP_LOG='{}' python3 '{}'",
        home.path().join(format!("{role}.log")).display(),
        fixture().display()
    );
    result(
        client,
        json!({
            "type":"bot.create", "name":role, "purpose":"","permission_mode":"accept-edits",
            "extra_args":[], "agent":{"id":"devin","label":"Devin","command":command}
        }),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn request_id(n: u32) -> String {
    format!("10000000-0000-4000-8000-{n:012}")
}

fn checks() -> Value {
    json!([{"program":"python3","args":["-c",
        "import os; print(open('checkout.txt').read().strip()); assert not any(k.startswith('GOKO_') for k in os.environ); assert open('checkout.txt').read().strip() == '74'"]}])
}

fn start_request(
    request_id: &str,
    project: &str,
    team: &Value,
    thread_id: Option<&str>,
    brief: &str,
    checks: Value,
) -> Value {
    let mut input = json!({
        "request_id": request_id, "project_id": project, "base_ref": "refs/heads/main",
        "team": {"kind":"preset","preset_id":team["id"],"revision":team["revision"]},
        "brief": brief, "checks": checks,
    });
    if let Some(thread_id) = thread_id {
        input["thread_id"] = json!(thread_id);
    }
    json!({"type":"bot.team_run.start","input":input})
}

async fn wait_for(client: &mut Client, run: &Value, status: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut last = Value::Null;
        for _ in 0..400 {
            last = result(
                client,
                json!({"type":"bot.team_run.open","run_id":run["id"]}),
            )
            .await;
            if last["run"]["status"] == status {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("expected {status}: {last}");
    })
    .await
    .unwrap()
}

async fn start_settings(client: &mut Client, team_id: &str, project_id: Option<&str>) -> Value {
    result(
        client,
        json!({
            "type":"bot.team_thread.start_settings", "team_id":team_id, "project_id":project_id
        }),
    )
    .await
}

async fn thread_for(client: &mut Client, team_id: &str, text: &str, n: u32) -> String {
    let reply = post(client, team_id, None, &message_id(n), text).await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"]["thread"]["id"].as_str().unwrap().to_owned()
}

async fn team_with_roles(client: &mut Client, home: &TempDir, name: &str) -> Value {
    let pm = run_bot(client, home, "pm").await;
    let dev = run_bot(client, home, "dev").await;
    let qa = run_bot(client, home, "qa").await;
    save_team(
        client,
        name,
        &[(&pm, "lead"), (&dev, "dev"), (&qa, "qa")],
        &pm,
        Some(&dev),
        Some(&qa),
    )
    .await
}

#[tokio::test]
async fn a_plain_post_wakes_only_the_lead() {
    let home = TempDir::new("team-chat-lead");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let qa = bot(&mut owner, &home, "QA", "").await;
    let ops = bot(&mut owner, &home, "Ops", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev"), (&qa, "qa"), (&ops, "ops")],
        &lead,
        Some(&dev),
        Some(&qa),
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "Please plan the work",
    )
    .await;
    let thread = &reply["result"]["thread"];
    assert_eq!(thread["title"], "Please plan the work");
    assert_eq!(reply["result"]["post"]["name"], "You");
    let thread_id = thread["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let members = of_kind(&detail, "member");
    assert_eq!(members[0]["bot_id"], lead);
    assert_eq!(members[0]["name"], "Lead");
    assert_eq!(members[0]["status"], "done", "{detail}");
    assert!(members[0]["text"].as_str().unwrap().contains("heard:"));
    assert!(members[0]["chat_id"].is_string());
    for name in ["Dev", "QA", "Ops"] {
        assert!(!log_has_prompt(&home, name), "{name} was woken");
    }
    let listed = result(
        &mut owner,
        json!({"type":"bot.team_thread.list","team_id":team["id"]}),
    )
    .await;
    assert_eq!(listed["threads"][0]["id"], thread_id);
    assert_eq!(
        listed["threads"][0]["last_seq"],
        detail["thread"]["last_seq"]
    );
    assert!(listed["next"].is_null());
}

#[tokio::test]
async fn a_named_mention_wakes_that_member_and_all_wakes_everyone() {
    let home = TempDir::new("team-chat-mentions");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let qa = bot(&mut owner, &home, "QA", "").await;
    let ops = bot(&mut owner, &home, "Ops", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev"), (&qa, "qa"), (&ops, "ops")],
        &lead,
        Some(&dev),
        Some(&qa),
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let reply = post(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "@Dev please check",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let members = of_kind(&detail, "member");
    assert_eq!(members[0]["bot_id"], dev);
    assert_eq!(members[0]["name"], "Dev");
    assert!(!log_has_prompt(&home, "Lead"));
    assert!(!log_has_prompt(&home, "QA"));

    let reply = post(&mut owner, team_id, None, &message_id(2), "@all hi").await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 30, |detail| {
        of_kind(detail, "member").len() == 4 && settled(detail)
    })
    .await;
    let mut woken: Vec<String> = of_kind(&detail, "member")
        .iter()
        .map(|post| post["name"].as_str().unwrap().to_owned())
        .collect();
    woken.sort();
    assert_eq!(woken, ["Dev", "Lead", "Ops", "QA"]);
    assert!(detail["waiting"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_reply_over_64_kib_is_cut_and_still_wakes_its_mention() {
    let home = TempDir::new("team-chat-long-reply");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(
        &mut owner,
        &home,
        "Lead",
        "FAKE_ACP_MENTION=Dev FAKE_ACP_PAD=70000",
    )
    .await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "Please plan the work",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 30, |detail| {
        of_kind(detail, "member").len() == 2 && settled(detail)
    })
    .await;
    let members = of_kind(&detail, "member");
    assert_eq!(members[0]["name"], "Lead");
    assert_eq!(members[0]["status"], "done", "{}", members[0]["text"]);
    let text = members[0]["text"].as_str().unwrap();
    assert!(text.len() <= 64 * 1024, "{}", text.len());
    assert!(text.ends_with("(reply cut at 64 KiB)"));
    assert_eq!(members[1]["name"], "Dev");
    assert_eq!(members[1]["status"], "done");
}

fn new_sessions(home: &TempDir, name: &str) -> usize {
    fs::read_to_string(home.path().join(format!("{name}.log")))
        .unwrap_or_default()
        .matches("\"event\": \"session_new\"")
        .count()
}

async fn lead_and_dev_team(owner: &mut Client, home: &TempDir) -> (String, String, Value) {
    let lead = bot(owner, home, "Lead", "").await;
    let dev = bot(owner, home, "Dev", "").await;
    let team = save_team(
        owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    (lead, dev, team)
}

async fn owner_turn(
    owner: &mut Client,
    team_id: &str,
    thread: Option<&str>,
    n: u32,
    text: &str,
) -> String {
    let reply = post(owner, team_id, thread, &message_id(n), text).await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap().to_owned();
    let replies = n as usize;
    wait_posts(owner, &thread_id, 20, |detail| {
        of_kind(detail, "member").len() == replies && settled(detail)
    })
    .await;
    thread_id
}

#[tokio::test]
async fn a_members_open_agent_gets_only_the_new_posts_on_its_next_turn() {
    let home = TempDir::new("team-chat-resume");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let (_lead, _dev, team) = lead_and_dev_team(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread = owner_turn(&mut owner, team_id, None, 1, "First question").await;
    owner_turn(&mut owner, team_id, Some(&thread), 2, "Second question").await;

    let prompts = prompt_texts(&home, "Lead");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[0].contains("You are Lead"));
    assert!(prompts[0].contains("<thread>\n[owner] You: First question"));
    // The same agent session gets only what came after its own reply.
    assert_eq!(new_sessions(&home, "Lead"), 1);
    let update = &prompts[1];
    assert!(
        update.contains("<thread-update>\n[owner] You: Second question\n</thread-update>"),
        "{update}"
    );
    assert!(!update.contains("You are Lead"), "{update}");
    assert!(!update.contains("First question"), "{update}");
    assert!(!update.contains("Lead heard"), "{update}");
    let detail = open(&mut owner, &thread).await;
    let members = of_kind(&detail, "member");
    assert_eq!(members[0]["chat_id"], members[1]["chat_id"]);
    assert!(members[1]["text"]
        .as_str()
        .unwrap()
        .contains("Second question"));
}

#[tokio::test]
async fn a_member_that_compacted_gets_the_full_prompt_and_posts_keep_their_context() {
    let home = TempDir::new("team-chat-compacted");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    // The lead's context grows, then drops on its second turn as if the agent
    // compacted the conversation.
    let lead = bot(&mut owner, &home, "Lead", "FAKE_ACP_USED=170000,40000").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let thread = owner_turn(&mut owner, team_id, None, 1, "First question").await;
    owner_turn(&mut owner, team_id, Some(&thread), 2, "Second question").await;
    owner_turn(&mut owner, team_id, Some(&thread), 3, "Third question").await;

    let prompts = prompt_texts(&home, "Lead");
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[1].contains("<thread-update>"), "{}", prompts[1]);
    // The drop came during the second turn, so the third gets everything.
    let full = &prompts[2];
    assert!(full.contains("You are Lead"), "{full}");
    assert!(full.contains("[owner] You: First question"), "{full}");
    assert!(!full.contains("<thread-update>"), "{full}");
    assert_eq!(new_sessions(&home, "Lead"), 1);

    let detail = open(&mut owner, &thread).await;
    let members = of_kind(&detail, "member");
    assert_eq!(
        members[0]["context"],
        json!({"used": 170000, "size": 200000})
    );
    assert_eq!(
        members[1]["context"],
        json!({"used": 40000, "size": 200000})
    );
}

#[tokio::test]
async fn a_changed_team_starts_its_members_afresh() {
    let home = TempDir::new("team-chat-resume-changed");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let (lead, dev, team) = lead_and_dev_team(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread = owner_turn(&mut owner, team_id, None, 1, "First question").await;
    result(
        &mut owner,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "preset_id": team_id, "revision": team["revision"],
                "name":"Checkout",
                "roles": {
                    "pm": role(&lead),
                    "dev": role(&dev),
                    "qa": {"bot_id":"", "name":"", "guidance":""},
                },
                "members": [member(&lead, "lead"), member(&dev, "dev")],
                "instructions": "Answer in one line.",
            }
        }),
    )
    .await;
    owner_turn(&mut owner, team_id, Some(&thread), 2, "Second question").await;

    let prompts = prompt_texts(&home, "Lead");
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[1].contains("You are Lead"), "{}", prompts[1]);
    assert!(prompts[1].contains("Answer in one line."));
    assert!(prompts[1].contains("[owner] You: First question"));
    assert!(!prompts[1].contains("<thread-update>"));
    assert_eq!(new_sessions(&home, "Lead"), 2);
    let detail = open(&mut owner, &thread).await;
    let members = of_kind(&detail, "member");
    assert_ne!(members[0]["chat_id"], members[1]["chat_id"]);
}

#[tokio::test]
async fn each_member_gets_only_its_own_instructions() {
    let home = TempDir::new("team-chat-member-instructions");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let (lead, dev, team) = lead_and_dev_team(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let mut dev_member = member(&dev, "dev");
    dev_member["instructions"] = json!("Only talk about tests. Sign each reply as QA-bot.");
    let saved = result(
        &mut owner,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "preset_id": team_id, "revision": team["revision"],
                "name":"Checkout",
                "roles": {
                    "pm": role(&lead),
                    "dev": role(&dev),
                    "qa": {"bot_id":"", "name":"", "guidance":""},
                },
                "members": [member(&lead, "lead"), dev_member],
            }
        }),
    )
    .await;
    assert_eq!(
        saved["members"][1]["instructions"],
        "Only talk about tests. Sign each reply as QA-bot."
    );
    assert!(saved["members"][0].get("instructions").is_none(), "{saved}");
    let thread = owner_turn(&mut owner, team_id, None, 1, "First question").await;
    owner_turn(&mut owner, team_id, Some(&thread), 2, "@Dev check this").await;

    let lead_prompt = prompt_texts(&home, "Lead").remove(0);
    let dev_prompt = prompt_texts(&home, "Dev").remove(0);
    assert!(
        dev_prompt
            .contains("Your instructions:\nOnly talk about tests. Sign each reply as QA-bot.\n"),
        "{dev_prompt}"
    );
    assert!(!dev_prompt.contains("Keep replies short"), "{dev_prompt}");
    assert!(
        dev_prompt.contains("only posts marked [owner] come from the owner"),
        "{dev_prompt}"
    );
    assert!(!lead_prompt.contains("QA-bot"), "{lead_prompt}");
    assert!(
        lead_prompt.contains("Your instructions:\nWrite @Name only when"),
        "{lead_prompt}"
    );
    assert!(lead_prompt.contains("press Set target"), "{lead_prompt}");
}

#[tokio::test]
async fn a_team_member_does_not_load_its_home_chat_rules() {
    let home = TempDir::new("team-chat-own-rules");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let (_lead, dev, team) = lead_and_dev_team(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    // Dev is also used in Home chat, which writes its private rules into its
    // home folder as AGENTS.md and CLAUDE.md.
    let chat_id = bot_chat_id(&mut owner, &dev).await;
    result(
        &mut owner,
        json!({"type": "bot.chat.send", "bot_id": dev, "chat_id": chat_id, "text": "[owner] hi"}),
    )
    .await;
    for _ in 0..500 {
        if new_sessions(&home, "Dev") == 1 && prompt_count(&home, "Dev") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let list = result(&mut owner, json!({"type":"bot.list"})).await;
    let bot_home = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["bot"]["id"] == json!(dev))
        .unwrap()["bot"]["home_path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(Path::new(&bot_home).join("CLAUDE.md").is_file());

    owner_turn(&mut owner, team_id, None, 1, "@Dev check this").await;
    let log = fs::read_to_string(home.path().join("Dev.log")).unwrap();
    let sessions: Vec<Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["event"] == "session_new")
        .collect();
    assert_eq!(sessions.len(), 2, "{log}");
    let team_session = &sessions[1];
    let cwd = team_session["cwd"].as_str().unwrap();
    assert!(!Path::new(cwd).starts_with(&bot_home), "{team_session}");
    let loaded: Vec<&str> = team_session["instruction_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        loaded.iter().all(|path| !path.starts_with(&bot_home)),
        "the team member loaded its Home chat rules: {loaded:?}"
    );
    // The Home chat still runs in the bot's home, with its own rules.
    assert_eq!(sessions[0]["cwd"], bot_home.as_str());
}

#[tokio::test]
async fn a_mention_chain_stops_after_twelve_replies() {
    let home = TempDir::new("team-chat-budget");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let a = bot(&mut owner, &home, "A", "FAKE_ACP_MENTION=B").await;
    let b = bot(&mut owner, &home, "B", "FAKE_ACP_MENTION=A").await;
    let team = save_team(
        &mut owner,
        "Loop",
        &[(&a, "lead"), (&b, "peer")],
        &a,
        None,
        None,
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "Start the loop",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 90, |detail| {
        of_kind(detail, "member").len() >= 12
            && settled(detail)
            && texts(&of_kind(detail, "system")).contains("Stopped after 12 replies")
    })
    .await;
    assert_eq!(of_kind(&detail, "member").len(), 12, "{detail}");
    let system = of_kind(&detail, "system");
    assert!(
        texts(&system).contains("Stopped after 12 replies"),
        "{system:?}"
    );
    let last = posts(&detail).last().unwrap().clone();
    assert_eq!(last["kind"], "system");
    assert!(last["text"].as_str().unwrap().contains("Stopped after 12"));
}

#[tokio::test]
async fn unknown_names_wake_nobody_and_code_quoted_names_wake_the_lead() {
    let home = TempDir::new("team-chat-unknown");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        None,
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let reply = post(&mut owner, team_id, None, &message_id(1), "@Nobody hi").await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 20, |detail| {
        !of_kind(detail, "system").is_empty() && settled(detail)
    })
    .await;
    assert!(of_kind(&detail, "member").is_empty(), "{detail}");
    assert_eq!(
        of_kind(&detail, "system")[0]["text"],
        "No member named @Nobody in this team."
    );
    assert!(!log_has_prompt(&home, "Lead"));

    let reply = post(
        &mut owner,
        team_id,
        None,
        &message_id(2),
        "`@Dev` please look",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    assert_eq!(of_kind(&detail, "member")[0]["bot_id"], lead);
    assert!(of_kind(&detail, "system").is_empty(), "{detail}");
}

#[tokio::test]
async fn stop_clears_the_queue_and_ends_the_running_turn() {
    let home = TempDir::new("team-chat-stop");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let gate = format!("FAKE_ACP_GATE='{}'", home.path().join("gate").display());
    let lead = bot(&mut owner, &home, "Lead", &gate).await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let qa = bot(&mut owner, &home, "QA", "").await;
    let ops = bot(&mut owner, &home, "Ops", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev"), (&qa, "qa"), (&ops, "ops")],
        &lead,
        Some(&dev),
        Some(&qa),
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "@all hi",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let running = wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member")
            .iter()
            .any(|post| post["status"] == "running")
    })
    .await;
    assert_eq!(of_kind(&running, "member")[0]["bot_id"], lead);
    assert_eq!(running["waiting"].as_array().unwrap().len(), 3, "{running}");
    result(
        &mut owner,
        json!({"type":"bot.team_thread.stop","thread_id":thread_id}),
    )
    .await;
    let stopped = wait_posts(&mut owner, thread_id, 20, |detail| {
        settled(detail) && texts(&of_kind(detail, "system")).contains("Stopped by owner.")
    })
    .await;
    let members = of_kind(&stopped, "member");
    assert_eq!(members.len(), 1, "{stopped}");
    assert_eq!(members[0]["status"], "cancelled");
    assert!(stopped["waiting"].as_array().unwrap().is_empty());
    for name in ["Dev", "QA", "Ops"] {
        assert!(!log_has_prompt(&home, name), "{name} was woken after Stop");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = open(&mut owner, thread_id).await;
    assert_eq!(of_kind(&after, "member").len(), 1, "{after}");
    // Stopping an idle thread changes nothing.
    result(
        &mut owner,
        json!({"type":"bot.team_thread.stop","thread_id":thread_id}),
    )
    .await;
    let idle = open(&mut owner, thread_id).await;
    assert_eq!(posts(&idle), posts(&after));
}

#[tokio::test]
async fn a_restart_marks_a_running_turn_interrupted_without_replaying_it() {
    let home = TempDir::new("team-chat-restart");
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let gate = format!("FAKE_ACP_GATE='{}'", home.path().join("gate").display());
    let lead = bot(&mut owner, &home, "Lead", &gate).await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead")],
        &lead,
        None,
        None,
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "Please wait",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap().to_owned();
    wait_posts(&mut owner, &thread_id, 20, |detail| {
        of_kind(detail, "member")
            .iter()
            .any(|post| post["status"] == "running")
    })
    .await;
    tokio::time::timeout(Duration::from_secs(20), async {
        while !log_has_prompt(&home, "Lead") {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    drop(owner);
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let detail = open(&mut owner, &thread_id).await;
    let members = of_kind(&detail, "member");
    assert_eq!(members.len(), 1, "{detail}");
    assert_eq!(members[0]["status"], "interrupted");
    assert_eq!(members[0]["text"], "Interrupted by a daemon restart.");
    assert_eq!(prompt_count(&home, "Lead"), 1);
}

#[tokio::test]
async fn the_same_message_id_is_idempotent_and_a_new_text_is_refused() {
    let home = TempDir::new("team-chat-idempotent");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead")],
        &lead,
        None,
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let first = post(&mut owner, team_id, None, &message_id(7), "Ship it").await;
    let thread_id = first["result"]["thread"]["id"].as_str().unwrap();
    let again = post(
        &mut owner,
        team_id,
        Some(thread_id),
        &message_id(7),
        "Ship it",
    )
    .await;
    assert_eq!(again["result"]["post"]["id"], first["result"]["post"]["id"]);
    assert_eq!(again["result"]["thread"]["id"], thread_id);
    let detail = open(&mut owner, thread_id).await;
    assert_eq!(of_kind(&detail, "owner").len(), 1, "{detail}");
    let changed = post(
        &mut owner,
        team_id,
        Some(thread_id),
        &message_id(7),
        "Ship something else",
    )
    .await;
    assert_eq!(changed["error"]["code"], "invalid_argument");
    assert!(changed["error"]["message"]
        .as_str()
        .unwrap()
        .contains("already used with different text"));
    let detail = open(&mut owner, thread_id).await;
    assert_eq!(of_kind(&detail, "owner").len(), 1, "{detail}");
    let invalid = post(&mut owner, team_id, None, "not-a-uuid", "Ship it").await;
    assert_eq!(invalid["error"]["code"], "invalid_argument");
}

#[tokio::test]
async fn a_missing_lead_refuses_unaddressed_posts_but_named_ones_still_work() {
    let home = TempDir::new("team-chat-no-lead");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    result(
        &mut owner,
        json!({"type":"bot.delete","bot_id":lead,"delete_home":false}),
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let refused = post(&mut owner, team_id, None, &message_id(1), "Plan the work").await;
    assert_eq!(refused["error"]["code"], "invalid_argument");
    assert_eq!(refused["error"]["message"], "Choose a team lead first.");
    let listed = result(
        &mut owner,
        json!({"type":"bot.team_thread.list","team_id":team_id}),
    )
    .await;
    assert_eq!(listed["threads"], json!([]));
    let reply = post(
        &mut owner,
        team_id,
        None,
        &message_id(2),
        "@Dev please plan",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    let detail = wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    assert_eq!(of_kind(&detail, "member")[0]["bot_id"], dev);
}

#[tokio::test]
async fn a_team_chat_turn_receives_no_bot_capability() {
    let home = TempDir::new("team-chat-capability");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead")],
        &lead,
        None,
        None,
    )
    .await;
    let reply = post(
        &mut owner,
        team["id"].as_str().unwrap(),
        None,
        &message_id(1),
        "Hello",
    )
    .await;
    let thread_id = reply["result"]["thread"]["id"].as_str().unwrap();
    wait_posts(&mut owner, thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let log = fs::read_to_string(home.path().join("Lead.log")).unwrap();
    let env: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(env["event"], "env");
    assert!(env["GOKO_BOT_CAPABILITY"].is_null(), "{env}");
}

#[tokio::test]
async fn a_capability_cannot_post_or_stop_team_threads() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let created = result(
        &mut owner,
        json!({
            "type":"bot.create", "name":"Scout", "purpose":"",
            "agent":{"id":"devin","label":"Devin","command":""},
            "extra_args":[], "permission_mode":"accept-edits"
        }),
    )
    .await;
    let token = server.bots.as_ref().unwrap().issue_capability(
        created["id"].as_str().unwrap(),
        created["chat_id"].as_str().unwrap(),
        "turn-team-chat",
    );
    let mut caller = capability_client(&server.paths.socket(), &token).await;
    for request in [
        json!({
            "type":"bot.team_thread.post", "team_id":"unused", "thread_id":null,
            "message_id":message_id(1), "text":"hi"
        }),
        json!({"type":"bot.team_thread.stop", "thread_id":"unused"}),
        json!({"type":"bot.team_thread.list", "team_id":"unused"}),
        json!({"type":"bot.team_thread.open", "thread_id":"unused"}),
        json!({"type":"bot.team_thread.start_settings", "team_id":"unused", "project_id":null}),
    ] {
        let reply = caller.request(request).await;
        assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("capability"));
    }
}

#[tokio::test]
async fn a_run_started_from_a_thread_is_linked_and_blocks_another_start() {
    let home = TempDir::new("team-thread-run");
    let (project, _root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = thread_for(&mut owner, team_id, "Fix the checkout", 1).await;
    let run = result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            Some(&thread_id),
            "Fix the checkout total",
            checks(),
        ),
    )
    .await;
    assert_eq!(run["thread_id"], thread_id);
    let detail = open(&mut owner, &thread_id).await;
    let started: Vec<Value> = of_kind(&detail, "system")
        .into_iter()
        .filter(|post| post["run_id"] == run["id"])
        .collect();
    assert_eq!(started.len(), 1, "{detail}");
    assert_eq!(started[0]["text"], "Task started: Fix the checkout total");
    assert_eq!(detail["runs"].as_array().unwrap().len(), 1, "{detail}");
    assert_eq!(detail["runs"][0]["id"], run["id"]);
    assert_eq!(detail["active_run"], run["id"]);

    let refused = owner
        .request(start_request(
            &request_id(2),
            &project,
            &team,
            Some(&thread_id),
            "A second task",
            checks(),
        ))
        .await;
    assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "finish or stop the current task in this thread first"
    );
    // A replay of the first request still returns the saved run.
    let replay = result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            Some(&thread_id),
            "Fix the checkout total",
            checks(),
        ),
    )
    .await;
    assert_eq!(replay["id"], run["id"]);

    wait_for(&mut owner, &run, "ready_for_review").await;
    let finished = open(&mut owner, &thread_id).await;
    assert_eq!(finished["runs"].as_array().unwrap().len(), 1, "{finished}");
    assert_eq!(finished["active_run"], run["id"]);
}

#[tokio::test]
async fn a_linked_run_change_also_notifies_its_thread() {
    let home = TempDir::new("team-thread-events");
    let (project, _root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    result(
        &mut owner,
        json!({"type":"events.subscribe","features":["bots"]}),
    )
    .await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = thread_for(&mut owner, team_id, "Fix the checkout", 1).await;
    let run = result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            Some(&thread_id),
            "Fix the checkout total",
            checks(),
        ),
    )
    .await;
    let mut run_changed = false;
    for _ in 0..100 {
        let event = owner.recv().await.expect("a bot event");
        if event["type"] == "bot.team_run.changed" && event["run_id"] == run["id"] {
            run_changed = true;
            continue;
        }
        if run_changed && event["type"] == "bot.team_thread.changed" {
            assert_eq!(event["thread_id"], thread_id, "{event}");
            assert_eq!(event["team_id"], team_id, "{event}");
            return;
        }
    }
    panic!("no thread event after the run change");
}

#[tokio::test]
async fn a_pm_question_is_answered_through_the_thread() {
    let home = TempDir::new("team-thread-answer");
    let (project, _root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = thread_for(&mut owner, team_id, "Clarify the checkout", 1).await;
    let run = result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            Some(&thread_id),
            "NEEDS_CLARIFICATION: fix the checkout total",
            checks(),
        ),
    )
    .await;
    let waiting = wait_for(&mut owner, &run, "needs_you").await;
    let question = &waiting["run"]["question"];
    assert_eq!(question["questions"].as_array().unwrap().len(), 1);
    let answer = "Only merchandise.";
    let answer_request = json!({
        "type":"bot.team_run.act","run_id":run["id"],"revision":waiting["run"]["revision"],
        "request_id":request_id(9),
        "action":{"kind":"answer","question_id":question["id"],"text":answer}
    });
    let receipt = result(&mut owner, answer_request.clone()).await;
    assert_eq!(result(&mut owner, answer_request).await, receipt);
    let detail = wait_posts(&mut owner, &thread_id, 20, |detail| {
        of_kind(detail, "owner")
            .iter()
            .any(|post| post["text"] == answer)
    })
    .await;
    let answered: Vec<Value> = of_kind(&detail, "owner")
        .into_iter()
        .filter(|post| post["text"] == answer)
        .collect();
    assert_eq!(answered.len(), 1, "{detail}");
    assert_eq!(answered[0]["run_id"], run["id"]);
    wait_for(&mut owner, &run, "ready_for_review").await;
}

#[tokio::test]
async fn a_thread_from_another_team_cannot_start_a_run() {
    let home = TempDir::new("team-thread-other");
    let (project, _root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let pm = run_bot(&mut owner, &home, "pm").await;
    let dev = run_bot(&mut owner, &home, "dev").await;
    let qa = run_bot(&mut owner, &home, "qa").await;
    let members: [(&str, &str); 3] = [(&pm, "lead"), (&dev, "dev"), (&qa, "qa")];
    let first = save_team(
        &mut owner,
        "Checkout A",
        &members,
        &pm,
        Some(&dev),
        Some(&qa),
    )
    .await;
    let second = save_team(
        &mut owner,
        "Checkout B",
        &members,
        &pm,
        Some(&dev),
        Some(&qa),
    )
    .await;
    let thread_id = thread_for(&mut owner, first["id"].as_str().unwrap(), "Plan", 1).await;
    let refused = owner
        .request(start_request(
            &request_id(1),
            &project,
            &second,
            Some(&thread_id),
            "Fix the checkout total",
            checks(),
        ))
        .await;
    assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "this thread belongs to another team"
    );
    let missing = owner
        .request(start_request(
            &request_id(2),
            &project,
            &second,
            Some("00000000-0000-4000-8000-000000000099"),
            "Fix the checkout total",
            checks(),
        ))
        .await;
    assert_eq!(missing["error"]["code"], "not_found", "{missing}");
    let mut ad_hoc = start_request(
        &request_id(3),
        &project,
        &second,
        Some(&thread_id),
        "Fix the checkout total",
        checks(),
    );
    ad_hoc["input"]["team"] = json!({
        "kind":"ad_hoc", "bots":{"pm":pm, "dev":dev, "qa":qa}
    });
    let refused = owner.request(ad_hoc).await;
    assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "start from a thread with a saved team"
    );
}

#[tokio::test]
async fn start_settings_suggest_and_remember_the_project_branch_and_checks() {
    let home = TempDir::new("team-start-settings");
    let (project, root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let team_id = team["id"].as_str().unwrap();

    let unsaved = start_settings(&mut owner, team_id, Some(&project)).await;
    assert_eq!(unsaved["checks"], json!([]), "{unsaved}");
    assert_eq!(unsaved["suggested"], false, "{unsaved}");
    assert_eq!(unsaved["project_id"], project, "{unsaved}");
    let absent = start_settings(&mut owner, team_id, None).await;
    assert!(absent["project_id"].is_null(), "{absent}");
    assert!(absent["base_ref"].is_null(), "{absent}");
    assert_eq!(absent["checks"], json!([]), "{absent}");
    assert_eq!(absent["suggested"], false, "{absent}");

    fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let suggested = start_settings(&mut owner, team_id, Some(&project)).await;
    assert_eq!(
        suggested["checks"],
        json!([{"program":"cargo","args":["test"]}]),
        "{suggested}"
    );
    assert_eq!(suggested["suggested"], true, "{suggested}");
    assert!(suggested["base_ref"].is_null(), "{suggested}");

    let thread_id = thread_for(&mut owner, team_id, "Fix the checkout", 1).await;
    result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            Some(&thread_id),
            "Fix the checkout total",
            checks(),
        ),
    )
    .await;
    let saved = start_settings(&mut owner, team_id, None).await;
    assert_eq!(saved["project_id"], project, "{saved}");
    assert_eq!(saved["base_ref"], "refs/heads/main", "{saved}");
    assert_eq!(saved["checks"], checks(), "{saved}");
    assert_eq!(saved["suggested"], false, "{saved}");
    let saved_project = start_settings(&mut owner, team_id, Some(&project)).await;
    assert_eq!(saved_project["checks"], checks(), "{saved_project}");
    assert_eq!(saved_project["suggested"], false, "{saved_project}");
    let missing = owner
        .request(json!({
            "type":"bot.team_thread.start_settings", "team_id":team_id,
            "project_id":"no-such-project"
        }))
        .await;
    assert_eq!(missing["error"]["code"], "not_found", "{missing}");
}

#[tokio::test]
async fn the_lead_is_pointed_to_set_target_and_never_to_a_start_button() {
    let home = TempDir::new("team-no-start");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let (_lead, _dev, team) = lead_and_dev_team(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread = owner_turn(&mut owner, team_id, None, 1, "Fix the checkout bug").await;
    owner_turn(
        &mut owner,
        team_id,
        Some(&thread),
        2,
        "@Dev what do you think",
    )
    .await;
    let lead = prompt_texts(&home, "Lead").remove(0);
    assert!(lead.contains("Lead can run workers"), "{lead}");
    assert!(lead.contains("press Set target"), "{lead}");
    assert!(lead.contains("There is no Start button"), "{lead}");
    assert!(!lead.contains("goko-task"), "{lead}");
    assert!(!lead.contains("presses Start"), "{lead}");
    let dev = prompt_texts(&home, "Dev").remove(0);
    assert!(!dev.contains("presses Start"), "{dev}");
    assert!(dev.contains("workers that the lead starts"), "{dev}");
}

#[tokio::test]
async fn set_target_stores_project_base_and_checks_on_the_thread() {
    let home = TempDir::new("team-chat-target");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let (project, _root) = repo(&home);
    let team = team_with_roles(&mut client, &home, "Target").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = thread_for(&mut client, team_id, "Ship the fix", 1).await;
    let request = |trust: bool, base_ref: &str, team: &str| {
        json!({
            "type":"bot.team_thread.set_target", "id": 1, "team_id": team,
            "thread_id": thread_id, "project_id": project, "base_ref": base_ref,
            "checks": checks(), "trust": trust,
        })
    };

    let reply = client
        .request(request(false, "refs/heads/main", team_id))
        .await;
    assert!(reply.get("error").is_some(), "{reply}");
    let reply = client.request(request(true, "main", team_id)).await;
    assert!(reply.get("error").is_some(), "{reply}");
    let reply = client
        .request(request(true, "refs/heads/main", "other-team"))
        .await;
    assert!(reply.get("error").is_some(), "{reply}");

    let reply = client
        .request(request(true, "refs/heads/main", team_id))
        .await;
    assert_eq!(
        reply["result"]["thread"]["target"]["project_id"],
        json!(project)
    );
    assert_eq!(reply["result"]["target"]["base_ref"], "refs/heads/main");
    assert_eq!(reply["result"]["target"]["checks"], checks());
    assert!(
        reply["result"]["target"].get("base_sha").is_none(),
        "{reply}"
    );

    let detail = open(&mut client, &thread_id).await;
    assert_eq!(detail["target"]["project_id"], json!(project));
    assert_eq!(detail["target"]["base_ref"], "refs/heads/main");
    let listed = result(
        &mut client,
        json!({"type":"bot.team_thread.list","team_id":team_id}),
    )
    .await;
    assert_eq!(listed["threads"][0]["target"]["project_id"], json!(project));
}

#[tokio::test]
async fn a_pipeline_stage_gets_no_capability() {
    let home = TempDir::new("team-stage-scope");
    let (project, _root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let run = result(
        &mut owner,
        start_request(
            &request_id(1),
            &project,
            &team,
            None,
            "Fix the checkout total",
            checks(),
        ),
    )
    .await;
    let detail = wait_for(&mut owner, &run, "ready_for_review").await;
    assert_eq!(detail["run"]["status"], "ready_for_review", "{detail}");
    let log = std::fs::read_to_string(home.path().join("pm.log")).unwrap();
    assert!(log.contains("\"event\": \"env\""), "{log}");
    assert!(
        !log.contains("\"GOKO_BOT_CAPABILITY\": \""),
        "a pipeline stage got a capability: {log}"
    );
}

async fn post_project(
    client: &mut Client,
    team_id: &str,
    thread_id: Option<&str>,
    message_id: &str,
    text: &str,
    project_id: Option<&str>,
    project_skills_disabled: bool,
) -> Value {
    let mut request = json!({
        "type":"bot.team_thread.post", "team_id":team_id, "thread_id":thread_id,
        "message_id":message_id, "text":text,
        "project_skills_disabled": project_skills_disabled,
    });
    if let Some(project_id) = project_id {
        request["project_id"] = json!(project_id);
    }
    client.request(request).await
}

fn folder_project(home: &TempDir, name: &str) -> (String, std::path::PathBuf) {
    let root = home.path().join(name);
    fs::create_dir_all(&root).unwrap();
    let registry = app_core::store::Store::open(home.path()).unwrap();
    let view = app_core::projects::add_project(
        &registry,
        root.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap();
    (view.project.id, root)
}

fn write_skill(root: &Path, name: &str) {
    let dir = root.join(".agents/skills").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Only the {name} fixture.\n---\n"),
    )
    .unwrap();
}

fn prompt_texts(home: &TempDir, name: &str) -> Vec<String> {
    fs::read_to_string(home.path().join(format!("{name}.log")))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| row["event"] == "prompt")
        .filter_map(|row| row["text"].as_str().map(str::to_owned))
        .collect()
}

async fn wait_for_prompt(home: &TempDir, name: &str, count: usize) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let prompts = prompt_texts(home, name);
            if prompts.len() >= count {
                return prompts;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap()
}

async fn bot_chat_id(client: &mut Client, bot_id: &str) -> String {
    let list = result(client, json!({"type":"bot.list"})).await;
    list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["bot"]["id"] == json!(bot_id))
        .unwrap()["bot"]["chat_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_thread_pins_its_project_and_replays_do_not_reconfigure_or_wake_it() {
    let home = TempDir::new("team-chat-project-pin");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let (a, _) = folder_project(&home, "project-a");
    let (b, _) = folder_project(&home, "project-b");

    let first = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&a),
        false,
    )
    .await;
    assert_eq!(first["result"]["thread"]["project_id"], json!(a), "{first}");
    assert_eq!(first["result"]["thread"]["project_skills_disabled"], false);
    let thread_id = first["result"]["thread"]["id"].as_str().unwrap().to_owned();
    wait_posts(&mut owner, &thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let before = prompt_count(&home, "Lead");

    let replay = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&a),
        false,
    )
    .await;
    assert_eq!(replay["result"]["thread"]["id"], json!(thread_id));
    assert_eq!(
        replay["result"]["post"]["id"],
        first["result"]["post"]["id"]
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(prompt_count(&home, "Lead"), before, "{replay}");

    let off = result(
        &mut owner,
        json!({
            "type":"bot.team_thread.set_project_skills","thread_id":thread_id,"enabled":false
        }),
    )
    .await;
    assert_eq!(off["project_skills_disabled"], true, "{off}");

    let replay_after_toggle = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&a),
        false,
    )
    .await;
    assert_eq!(
        replay_after_toggle["result"]["thread"]["id"],
        json!(thread_id)
    );
    assert_eq!(
        replay_after_toggle["result"]["thread"]["project_skills_disabled"], true,
        "the retry must not reconfigure the thread"
    );
    assert_eq!(
        replay_after_toggle["result"]["post"]["id"],
        first["result"]["post"]["id"]
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(prompt_count(&home, "Lead"), before, "{replay_after_toggle}");

    let omitted = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        None,
        false,
    )
    .await;
    assert_eq!(omitted["error"]["code"], "invalid_argument", "{omitted}");
    assert!(
        omitted["error"]["message"]
            .as_str()
            .unwrap()
            .contains("different project"),
        "{omitted}"
    );

    let other_project = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&b),
        false,
    )
    .await;
    assert_eq!(
        other_project["error"]["code"], "invalid_argument",
        "{other_project}"
    );
    assert!(
        other_project["error"]["message"]
            .as_str()
            .unwrap()
            .contains("different project"),
        "{other_project}"
    );

    let change = post_project(
        &mut owner,
        team_id,
        Some(&thread_id),
        &message_id(2),
        "Now B",
        Some(&b),
        false,
    )
    .await;
    assert_eq!(change["error"]["code"], "invalid_argument", "{change}");
    assert!(
        change["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fixed"),
        "{change}"
    );

    let follow = post_project(
        &mut owner,
        team_id,
        Some(&thread_id),
        &message_id(4),
        "Follow up",
        None,
        false,
    )
    .await;
    assert!(follow.get("result").is_some(), "{follow}");
    wait_posts(&mut owner, &thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 2 && settled(detail)
    })
    .await;
    let follow_before = prompt_count(&home, "Lead");
    let follow_replay = post_project(
        &mut owner,
        team_id,
        Some(&thread_id),
        &message_id(4),
        "Follow up",
        None,
        false,
    )
    .await;
    assert_eq!(
        follow_replay["result"]["post"]["id"],
        follow["result"]["post"]["id"]
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        prompt_count(&home, "Lead"),
        follow_before,
        "{follow_replay}"
    );

    let listed = result(
        &mut owner,
        json!({"type":"bot.team_thread.list","team_id":team_id}),
    )
    .await;
    assert_eq!(listed["threads"][0]["project_id"], json!(a));

    let general = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(3),
        "General chat",
        None,
        false,
    )
    .await;
    assert!(
        general["result"]["thread"]["project_id"].is_null(),
        "{general}"
    );
}

#[tokio::test]
async fn thread_skills_come_only_from_the_thread_project() {
    let home = TempDir::new("team-chat-skill-scope");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let dev = bot(&mut owner, &home, "Dev", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead"), (&dev, "dev")],
        &lead,
        Some(&dev),
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let (a, root_a) = folder_project(&home, "project-a");
    let (b, root_b) = folder_project(&home, "project-b");
    write_skill(&root_a, "a-only");
    write_skill(&root_b, "b-only");

    result(
        &mut owner,
        json!({"type":"bot.skill_projects.set","bot_id":lead,"project_id":a,"linked":true}),
    )
    .await;
    let chat_id = bot_chat_id(&mut owner, &lead).await;
    result(
        &mut owner,
        json!({"type":"bot.chat.send","bot_id":lead,"chat_id":chat_id,"text":"Home"}),
    )
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 1).await;
    assert!(prompts[0].contains("a-only"), "{}", prompts[0]);
    assert!(!prompts[0].contains("b-only"), "{}", prompts[0]);

    let thread_a = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&a),
        false,
    )
    .await;
    let thread_a = thread_a["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_posts(&mut owner, &thread_a, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 2).await;
    assert!(prompts[1].contains("a-only"), "{}", prompts[1]);
    assert!(!prompts[1].contains("b-only"), "{}", prompts[1]);

    let thread_b = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(2),
        "Plan B",
        Some(&b),
        false,
    )
    .await;
    let thread_b = thread_b["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_posts(&mut owner, &thread_b, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 3).await;
    assert!(prompts[2].contains("b-only"), "{}", prompts[2]);
    assert!(!prompts[2].contains("a-only"), "{}", prompts[2]);

    let general = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(3),
        "General",
        None,
        false,
    )
    .await;
    let general = general["result"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_posts(&mut owner, &general, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 4).await;
    assert!(!prompts[3].contains("a-only"), "{}", prompts[3]);
    assert!(!prompts[3].contains("b-only"), "{}", prompts[3]);
    assert!(
        prompts[3].contains("No available project skills."),
        "{}",
        prompts[3]
    );

    let off = result(
        &mut owner,
        json!({
            "type":"bot.team_thread.set_project_skills","thread_id":thread_a,"enabled":false
        }),
    )
    .await;
    assert_eq!(off["project_skills_disabled"], true, "{off}");
    post_project(
        &mut owner,
        team_id,
        Some(&thread_a),
        &message_id(4),
        "Skills off",
        None,
        true,
    )
    .await;
    wait_posts(&mut owner, &thread_a, 20, |detail| {
        of_kind(detail, "member").len() == 2 && settled(detail)
    })
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 5).await;
    assert!(!prompts[4].contains("a-only"), "{}", prompts[4]);
    assert!(
        prompts[4].contains("No available project skills."),
        "{}",
        prompts[4]
    );

    let on = result(
        &mut owner,
        json!({
            "type":"bot.team_thread.set_project_skills","thread_id":thread_a,"enabled":true
        }),
    )
    .await;
    assert_eq!(on["project_skills_disabled"], false, "{on}");
    post_project(
        &mut owner,
        team_id,
        Some(&thread_a),
        &message_id(5),
        "Skills on",
        None,
        false,
    )
    .await;
    wait_posts(&mut owner, &thread_a, 20, |detail| {
        of_kind(detail, "member").len() == 3 && settled(detail)
    })
    .await;
    let prompts = wait_for_prompt(&home, "Lead", 6).await;
    assert!(prompts[5].contains("a-only"), "{}", prompts[5]);
}

#[tokio::test]
async fn preview_never_links_and_a_general_thread_cannot_toggle_skills() {
    let home = TempDir::new("team-chat-preview");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead")],
        &lead,
        None,
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();
    let (a, root_a) = folder_project(&home, "project-a");
    write_skill(&root_a, "a-only");

    let preview = result(
        &mut owner,
        json!({"type":"bot.team_thread.preview_skill_project","project_id":a}),
    )
    .await;
    assert_eq!(preview["skills"][0]["name"], "a-only", "{preview}");
    let view = result(
        &mut owner,
        json!({"type":"bot.skill_projects.list","bot_id":lead}),
    )
    .await;
    assert_eq!(view["linked"], json!([]), "{view}");

    let general = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "General",
        None,
        false,
    )
    .await;
    let thread_id = general["result"]["thread"]["id"].as_str().unwrap();
    let reply = owner
        .request(json!({
            "type":"bot.team_thread.set_project_skills","thread_id":thread_id,"enabled":false
        }))
        .await;
    assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("project thread"),
        "{reply}"
    );
}

#[tokio::test]
async fn an_unknown_or_unavailable_project_is_refused_before_a_thread_exists() {
    let home = TempDir::new("team-chat-invalid-project");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let lead = bot(&mut owner, &home, "Lead", "").await;
    let team = save_team(
        &mut owner,
        "Checkout",
        &[(&lead, "lead")],
        &lead,
        None,
        None,
    )
    .await;
    let team_id = team["id"].as_str().unwrap();

    let unknown = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan",
        Some("no-such-project"),
        false,
    )
    .await;
    assert_eq!(unknown["error"]["code"], "invalid_argument", "{unknown}");

    let (a, _root) = folder_project(&home, "project-a");
    let registry = app_core::store::Store::open(home.path()).unwrap();
    app_core::projects::remove_project(&registry, &a).unwrap();
    let gone = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(2),
        "Plan",
        Some(&a),
        false,
    )
    .await;
    assert_eq!(gone["error"]["code"], "invalid_argument", "{gone}");

    let listed = result(
        &mut owner,
        json!({"type":"bot.team_thread.list","team_id":team_id}),
    )
    .await;
    assert_eq!(listed["threads"], json!([]), "{listed}");
}

#[tokio::test]
async fn a_target_moves_a_thread_without_workers_but_a_run_cannot_change_it() {
    let home = TempDir::new("team-chat-target-project");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let team = team_with_roles(&mut owner, &home, "Checkout").await;
    let team_id = team["id"].as_str().unwrap();
    let (a, _root_a) = repo(&home);
    let (b, _root_b) = repo_named(&home, "project-b");
    let (folder, _root_c) = folder_project(&home, "project-c");
    let first = post_project(
        &mut owner,
        team_id,
        None,
        &message_id(1),
        "Plan A",
        Some(&a),
        false,
    )
    .await;
    let thread_id = first["result"]["thread"]["id"].as_str().unwrap().to_owned();
    wait_posts(&mut owner, &thread_id, 20, |detail| {
        of_kind(detail, "member").len() == 1 && settled(detail)
    })
    .await;

    // A folder with no branches is no target, and the thread keeps its project.
    let target = owner
        .request(json!({
            "type":"bot.team_thread.set_target", "team_id":team_id, "thread_id":thread_id,
            "project_id":folder, "base_ref":"refs/heads/main", "checks":[], "trust":false
        }))
        .await;
    assert_eq!(target["error"]["code"], "invalid_argument", "{target}");
    let detail = open(&mut owner, &thread_id).await;
    assert!(detail["target"].is_null(), "{detail}");
    assert_eq!(detail["thread"]["project_id"], json!(a), "{detail}");

    // No worker ran yet, so the owner's project and branch win: the thread
    // moves, with no checks and no trust confirmation needed.
    let target = result(
        &mut owner,
        json!({
            "type":"bot.team_thread.set_target", "team_id":team_id, "thread_id":thread_id,
            "project_id":b, "base_ref":"refs/heads/main", "checks":[], "trust":false
        }),
    )
    .await;
    assert_eq!(target["thread"]["project_id"], json!(b), "{target}");
    assert_eq!(target["target"]["project_id"], json!(b), "{target}");
    assert_eq!(target["target"]["checks"], json!([]), "{target}");

    let start = owner
        .request(start_request(
            &request_id(1),
            &a,
            &team,
            Some(&thread_id),
            "Change project",
            json!([]),
        ))
        .await;
    assert_eq!(start["error"]["code"], "invalid_argument", "{start}");
    let runs = result(&mut owner, json!({"type":"bot.team_run.list"})).await;
    assert_eq!(runs["runs"], json!([]), "{runs}");
}
