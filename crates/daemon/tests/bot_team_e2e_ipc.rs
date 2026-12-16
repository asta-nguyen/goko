//! A whole team job over the real protocol: the owner posts once, the lead
//! plans chained tasks and starts a worker per ready task through `gokoc`,
//! every worker commits and reports `done`, and the lead is woken until all
//! tasks are completed.

#![cfg(unix)]

mod common;

use common::{Client, TempDir, TestServer};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py")
}

fn message_id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

async fn result(client: &mut Client, value: Value) -> Value {
    let reply = client.request(value).await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"].clone()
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

fn repo(home: &TempDir) -> (String, PathBuf) {
    let root = home.path().join("project");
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

async fn fake_bot(client: &mut Client, home: &Path, name: &str, env: &str) -> Value {
    let command = format!(
        "{env} FAKE_ACP_TEAM_CLI='{}' FAKE_ACP_LOG='{}' python3 '{}'",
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

/// A team whose lead plans `tasks` chained tasks and whose member `Dev` runs
/// the fake agent's `worker` case, on a thread bound to a fresh project.
async fn job(owner: &mut Client, home: &Path, project: &str, tasks: usize, worker: &str) -> String {
    let lead = fake_bot(
        owner,
        home,
        "Lead",
        &format!("FAKE_ACP_CASE=team_lead_chain FAKE_LEAD_TASKS={tasks}"),
    )
    .await;
    let dev = fake_bot(owner, home, "Dev", &format!("FAKE_ACP_CASE={worker}")).await;
    let snap = |bot: &Value| json!({"bot_id": bot["id"], "name": bot["name"], "guidance":""});
    let empty = json!({"bot_id":"","name":"","guidance":""});
    let team = result(
        owner,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "name":"Job",
                "roles": {"pm": snap(&lead), "dev": empty, "qa": empty},
                "members": [snap(&lead), snap(&dev)],
                "lead_runs_workers": true,
            }
        }),
    )
    .await;
    let team_id = team["id"].as_str().unwrap().to_owned();
    // A thread exists before it can be bound; its first post finds no target.
    let first = result(
        owner,
        json!({"type":"bot.team_thread.post","team_id":team_id,"thread_id":null,
               "message_id":message_id(1),"text":"Hello"}),
    )
    .await;
    let thread_id = first["thread"]["id"].as_str().unwrap().to_owned();
    wait_idle(owner, &thread_id).await;
    result(
        owner,
        json!({"type":"bot.team_thread.set_target","team_id":team_id,"thread_id":thread_id,
               "project_id":project,"base_ref":"refs/heads/main",
               "checks":[{"program":"python3","args":["-c","print(1)"]}],"trust":true}),
    )
    .await;
    result(
        owner,
        json!({"type":"bot.team_thread.post","team_id":team_id,"thread_id":thread_id,
               "message_id":message_id(2),"text":"Do the whole job"}),
    )
    .await;
    thread_id
}

async fn open(owner: &mut Client, thread_id: &str) -> Value {
    result(
        owner,
        json!({"type":"bot.team_thread.open","id":900,"thread_id":thread_id}),
    )
    .await
}

fn posts(detail: &Value) -> Vec<String> {
    detail["posts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|post| post["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn running(detail: &Value) -> bool {
    detail["posts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|post| post["status"] == "running")
        || detail["workers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|worker| worker["status"] == "running")
        || detail["waiting"]
            .as_array()
            .is_some_and(|waiting| !waiting.is_empty())
}

async fn wait_idle(owner: &mut Client, thread_id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if !running(&open(owner, thread_id).await) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the thread went idle");
}

/// Polls until the lead says every task is completed, or the thread has been
/// idle for a second (nothing running and nothing new posted).
async fn settle(owner: &mut Client, thread_id: &str) -> Value {
    let mut last = (0, std::time::Instant::now());
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let detail = open(owner, thread_id).await;
            let texts = posts(&detail);
            if texts.iter().any(|text| text.contains("ALL DONE")) {
                return detail;
            }
            if texts.len() != last.0 || running(&detail) {
                last = (texts.len(), std::time::Instant::now());
            } else if last.1.elapsed() > Duration::from_secs(1) {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the job settled")
}

async fn run_job(tasks: usize, worker: &str) -> Value {
    let home = TempDir::new("team-job");
    let (project, root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let thread_id = job(&mut owner, &home_path, &project, tasks, worker).await;
    let detail = settle(&mut owner, &thread_id).await;
    let texts = posts(&detail);
    let statuses: Vec<String> = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| format!("{}={}", task["id"], task["status"]))
        .collect();
    assert_eq!(statuses.len(), tasks, "{statuses:?}\n{texts:#?}");
    assert!(
        detail["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["status"] == "completed"),
        "every task completes: {statuses:?}\n{texts:#?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("ALL DONE")),
        "the lead saw the finished job: {texts:#?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("budget")),
        "no budget stop: {texts:#?}"
    );
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    detail
}

#[tokio::test]
async fn a_lead_finishes_a_three_step_job() {
    run_job(3, "team_worker_done").await;
}

// Eight chained tasks spend 1 + 2 x 8 turns: more than one owner post's window
// of 12, so only completed tasks refilling the window let the job finish.
#[tokio::test]
async fn a_lead_finishes_an_eight_step_job() {
    run_job(8, "team_worker_done").await;
}

#[tokio::test]
async fn a_worker_that_forgets_to_report_is_reminded_once() {
    let detail = run_job(3, "team_worker_forgets_once").await;
    let dispatches = detail["dispatches"].as_array().unwrap();
    assert_eq!(dispatches.len(), 3, "no task needed a second worker");
    for dispatch in dispatches {
        assert_eq!(dispatch["status"], "succeeded", "{dispatch}");
        assert_eq!(dispatch["summary"], "Reported when reminded", "{dispatch}");
    }
}
