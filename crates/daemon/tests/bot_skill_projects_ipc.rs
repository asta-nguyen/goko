//! Skill links are owner settings; bots receive scoped context, not authority.

#![cfg(unix)]

mod common;

use common::{Client, Daemon, TempDir, TestServer};
use daemon::paths::Paths;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

async fn result(client: &mut Client, request: Value) -> Value {
    let reply = client.request(request).await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"].clone()
}

async fn bot(client: &mut Client, command: &str) -> Value {
    result(
        client,
        json!({
            "type": "bot.create", "name": "Skill Scout", "purpose": "",
            "permission_mode": "read-only", "extra_args": [],
            "agent": {"id": "devin", "label": "Devin", "command": command}
        }),
    )
    .await
}

fn registered(home: &Path, root: &Path) -> String {
    let store = app_core::store::Store::open(home).unwrap();
    app_core::projects::add_project(
        &store,
        root.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap()
    .project
    .id
}

fn write_skill(root: &Path, name: &str, body: &str) -> PathBuf {
    let dir = root.join(".agents/skills").join(name);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("SKILL.md");
    fs::write(
        &file,
        format!("---\nname: {name}\ndescription: Work on the fixture.\n---\n{body}\n"),
    )
    .unwrap();
    file
}

fn list(bot: &Value) -> Value {
    json!({"type": "bot.skill_projects.list", "bot_id": bot["id"]})
}

fn set(bot: &Value, project_id: &str, linked: bool) -> Value {
    json!({
        "type": "bot.skill_projects.set", "bot_id": bot["id"],
        "project_id": project_id, "linked": linked
    })
}

#[tokio::test]
async fn preview_does_not_link_and_saved_links_survive_restart_and_project_removal() {
    let home = TempDir::new("skill-links");
    let root = home.path().join("fixture");
    write_skill(&root, "work-order", "Private fixture body");
    let id = registered(home.path(), &root);
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let bot = bot(&mut owner, "").await;
    let mut preview_request = list(&bot);
    preview_request["project_id"] = json!(id);
    let preview = result(&mut owner, preview_request).await;
    assert_eq!(preview["linked"], json!([]));
    assert_eq!(
        preview["preview"]["skills"],
        json!([
            {"name": "work-order", "description": "Work on the fixture."}
        ])
    );
    assert_eq!(result(&mut owner, list(&bot)).await["linked"], json!([]));
    for _ in 0..2 {
        let saved = result(&mut owner, set(&bot, &id, true)).await;
        assert_eq!(saved["linked"], json!([preview["preview"]]));
    }
    let refused = owner.request(set(&bot, "unregistered", true)).await;
    assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
    drop(owner);
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    assert_eq!(
        result(&mut owner, list(&bot)).await["linked"],
        json!([preview["preview"]])
    );
    let registry = app_core::store::Store::open(home.path()).unwrap();
    app_core::projects::remove_project(&registry, &id).unwrap();
    let listed = result(&mut owner, list(&bot)).await;
    assert_eq!(listed["linked"][0]["project_id"], id);
    assert_eq!(listed["linked"][0]["availability"], "unavailable");
    assert_eq!(
        result(&mut owner, set(&bot, &id, false)).await["linked"],
        json!([])
    );
}

#[tokio::test]
async fn a_bot_capability_cannot_read_or_change_skill_links() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = bot(&mut owner, "").await;
    let token = server.bots.as_ref().unwrap().issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "turn",
    );
    let mut caller = Client::authenticated(&server.paths.socket(), &token).await;
    for request in [
        list(&bot),
        set(&bot, "other", true),
        json!({"type": "bot.team_thread.preview_skill_project", "project_id": "other"}),
        json!({"type": "bot.team_thread.set_project_skills", "thread_id": "thread", "enabled": false}),
    ] {
        let reply = caller.request(request).await;
        assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("capability"),
            "{reply}"
        );
    }
}

#[tokio::test]
async fn concurrent_links_accumulate_and_the_twenty_link_cap_is_atomic() {
    let home = TempDir::new("skill-cap");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut first = common::connect(&paths).await;
    let mut second = common::connect(&paths).await;
    let bot = bot(&mut first, "").await;
    let projects: Vec<_> = (0..21)
        .map(|i| {
            let root = home.path().join(format!("folder-{i}"));
            fs::create_dir(&root).unwrap();
            registered(home.path(), &root)
        })
        .collect();
    tokio::join!(
        result(&mut first, set(&bot, &projects[0], true)),
        result(&mut second, set(&bot, &projects[1], true)),
    );
    for id in &projects[2..20] {
        result(&mut first, set(&bot, id, true)).await;
    }
    let refused = first.request(set(&bot, &projects[20], true)).await;
    assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
    let view = result(&mut first, list(&bot)).await;
    let linked = view["linked"].as_array().unwrap();
    assert_eq!(linked.len(), 20);
    assert!(projects[..20]
        .iter()
        .all(|id| linked.iter().any(|row| row["project_id"] == *id)));
    result(
        &mut first,
        json!({"type": "bot.delete", "bot_id": bot["id"], "delete_home": false}),
    )
    .await;
    let deleted = first.request(list(&bot)).await;
    assert_eq!(deleted["error"]["code"], "not_found", "{deleted}");
}

fn fake(log: &Path) -> String {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    format!(
        "FAKE_ACP_CASE=config FAKE_ACP_LOG='{}' python3 '{}'",
        log.display(),
        fixture.display()
    )
}

async fn rows(log: &Path, target: &str, count: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let rows: Vec<Value> = fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|row| row["event"] == target)
            .collect();
        if rows.len() >= count {
            return rows;
        }
        assert!(
            Instant::now() < deadline,
            "expected {count} {target} rows in {log:?}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn home_chat_replaces_its_index_after_unlink_without_restarting_the_custom_agent() {
    let home = TempDir::new("skill-home");
    let root = home.path().join("other-project");
    let file = write_skill(&root, "home-fixture-only", "Body is not injected.");
    let id = registered(home.path(), &root);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let log = home.path().join("agent.log");
    let bot = bot(&mut owner, &fake(&log)).await;
    result(&mut owner, set(&bot, &id, true)).await;
    result(
        &mut owner,
        json!({
            "type": "bot.chat.send", "bot_id": bot["id"], "chat_id": bot["chat_id"], "text": "First"
        }),
    )
    .await;
    let sent = rows(&log, "prompt", 1).await;
    let text = sent[0]["text"].as_str().unwrap();
    assert!(text.contains("home-fixture-only"), "{text}");
    assert!(
        text.contains(file.canonicalize().unwrap().to_str().unwrap()),
        "{text}"
    );
    assert!(!text.contains("Body is not injected."), "{text}");
    result(&mut owner, set(&bot, &id, false)).await;
    result(&mut owner, json!({
        "type": "bot.chat.send", "bot_id": bot["id"], "chat_id": bot["chat_id"], "text": "Second"
    })).await;
    let sent = rows(&log, "prompt", 2).await;
    let text = sent[1]["text"].as_str().unwrap();
    assert!(text.contains("No available project skills."), "{text}");
    assert!(!text.contains("home-fixture-only"), "{text}");
    let sessions = rows(&log, "session_new", 1).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["cwd"], bot["home_path"]);
    assert!(sessions[0]["meta"].is_null(), "{sessions:?}");
}

#[tokio::test]
async fn a_project_run_gets_the_pinned_checkout_index_not_the_linked_project_index() {
    let home = TempDir::new("skill-worktree");
    let root = home.path().join("fixture-project");
    write_skill(&root, "checkout-version", "Only in the pinned commit.");
    for args in [
        &["init", "-b", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.org",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-m",
            "Fixture",
        ],
    ] {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    write_skill(&root, "live-version", "Not in the pinned commit.");
    let id = registered(home.path(), &root);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let log = home.path().join("project-agent.log");
    let bot = bot(&mut owner, &fake(&log)).await;
    result(&mut owner, set(&bot, &id, true)).await;
    let run = result(
        &mut owner,
        json!({
            "type": "bot.project_run.start", "bot_id": bot["id"],
            "request_id": "749127d8-a6e9-440f-a68a-a30d4304f700",
            "project_id": id, "base_ref": "refs/heads/main",
            "brief": "Use checkout-version", "done_means": "Read the relevant skill"
        }),
    )
    .await;
    let sent = rows(&log, "prompt", 1).await;
    let text = sent[0]["text"].as_str().unwrap();
    let sessions = rows(&log, "session_new", 1).await;
    assert_eq!(sessions[0]["cwd"], run["path"]);
    assert!(
        text.contains(&format!(
            "{}/.agents/skills/checkout-version/SKILL.md",
            run["path"].as_str().unwrap()
        )),
        "{text}"
    );
    assert!(!text.contains("live-version"), "{text}");
    assert!(!text.contains(root.to_str().unwrap()), "{text}");
}
