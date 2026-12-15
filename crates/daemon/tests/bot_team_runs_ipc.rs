#![cfg(unix)]

mod common;

use common::{Client, Daemon, TempDir};
use daemon::paths::Paths;
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command, time::Duration};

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
    let root = home.path().join("project");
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

async fn result(client: &mut Client, value: Value) -> Value {
    let reply = client.request(value).await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"].clone()
}

async fn bot(client: &mut Client, home: &TempDir, role: &str, env: &str) -> Value {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let command = format!(
        "FAKE_ACP_CASE=team_{role} FAKE_ACP_LOG='{}' {env} python3 '{}'",
        home.path().join(format!("{role}.log")).display(),
        fixture.display()
    );
    result(client, json!({
        "type":"bot.create", "name":role,"purpose":"","permission_mode":"accept-edits","extra_args":[],
        "agent":{"id":"devin","label":"Devin","command":command}
    })).await["id"].clone()
}

async fn start_input(
    client: &mut Client,
    home: &TempDir,
    project: &str,
    brief: &str,
    env: &str,
) -> Value {
    let pm = if brief == "WAIT_FOR_RESTART" {
        bot(
            client,
            home,
            "pm",
            &format!("FAKE_ACP_GATE='{}'", home.path().join("gate").display()),
        )
        .await
    } else {
        bot(client, home, "pm", "").await
    };
    let dev = bot(client, home, "dev", env).await;
    let qa = bot(client, home, "qa", "").await;
    json!({
        "type":"bot.team_run.start",
        "input":{
            "request_id":"70377963-9a80-40b7-a655-1a0a10791e98", "project_id":project,
            "base_ref":"refs/heads/main","team":{"kind":"ad_hoc","bots":{"pm":pm,"dev":dev,"qa":qa}},
            "brief":brief,"checks":[{"program":"python3","args":["-c",
                "import os; print(open('checkout.txt').read().strip()); assert not any(k.startswith('GOKO_') for k in os.environ); assert open('checkout.txt').read().strip() == '74'"]}]
        }
    })
}

async fn wait_for(client: &mut Client, run: &Value, status: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(12), async {
        let mut last = Value::Null;
        for _ in 0..200 {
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

fn evidence_request(run: &Value, attempt: &Value) -> Value {
    json!({"type":"bot.team_run.open","run_id":run["id"],"attempt_id":attempt["id"]})
}

#[tokio::test]
async fn clarification_survives_restart_and_checks_both_delivery_shas_once() {
    let home = TempDir::new("team-loop");
    let (project, root) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let mut start = start_input(
        &mut owner,
        &home,
        &project,
        "NEEDS_CLARIFICATION",
        "FAKE_TEAM_REPAIR=1",
    )
    .await;
    let bots = &start["input"]["team"]["bots"];
    let mut roles = json!({
        "pm": { "bot_id": bots["pm"], "name": "pm", "guidance": "Clarify coupon scope" },
        "dev": { "bot_id": bots["dev"], "name": "dev", "guidance": "Fix checkout" },
        "qa": { "bot_id": bots["qa"], "name": "qa", "guidance": "Check the coupon" }
    });
    let preset = result(
        &mut owner,
        json!({
            "type": "bot.team_preset.act",
            "action": {"kind":"save","name":"Checkout bug fixes","roles":roles}
        }),
    )
    .await;
    start["input"]["team"] = json!({
        "kind":"preset","preset_id":preset["id"],"revision":preset["revision"]
    });
    let run = result(&mut owner, start.clone()).await;
    let waiting = wait_for(&mut owner, &run, "needs_you").await;
    assert_eq!(waiting["attempts"].as_array().unwrap().len(), 1);
    assert!(!home.path().join("dev.log").exists());
    roles["dev"]["guidance"] = json!("A different instruction for future runs");
    let edited = result(&mut owner, json!({
        "type": "bot.team_preset.act",
        "action": {"kind":"save","preset_id":preset["id"],"revision":preset["revision"],"name":"Checkout improvements","roles":roles}
    })).await;
    assert_eq!(edited["revision"], 2);
    drop(owner);
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let replay = result(&mut owner, start.clone()).await;
    assert_eq!(replay["question"], waiting["run"]["question"]);
    let mut changed_start = start;
    changed_start["input"]["brief"] = json!("Different task");
    assert!(owner.request(changed_start).await.get("error").is_some());
    let worker_env: Value = serde_json::from_str(
        fs::read_to_string(home.path().join("pm.log"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(worker_env["event"], "env");
    assert!(worker_env["GOKO_BOT_CAPABILITY"].is_null());
    let mut answer = json!({
        "type":"bot.team_run.act","run_id":run["id"],"revision":replay["revision"],
        "request_id":"957a0c8b-6fb7-4d29-9f19-be23482a0160",
        "action":{"kind":"answer","question_id":"wrong", "text":"Only merchandise."}
    });
    assert!(owner.request(answer.clone()).await.get("error").is_some());
    answer["action"]["question_id"] = replay["question"]["id"].clone();
    let receipt = result(&mut owner, answer.clone()).await;
    assert_eq!(result(&mut owner, answer).await, receipt);
    let detail = wait_for(&mut owner, &run, "ready_for_review").await;
    assert_eq!(detail["run"]["preset"]["name"], "Checkout bug fixes");
    assert_eq!(detail["run"]["roles"]["dev"]["guidance"], "Fix checkout");
    let attempts = detail["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 8, "{detail}");
    let checks: Vec<_> = attempts.iter().filter(|a| a["stage"] == "checks").collect();
    for (idx, check) in checks.iter().enumerate() {
        let evidence = result(&mut owner, evidence_request(&run, check)).await;
        let path = Path::new(check["path"].as_str().unwrap());
        let tested = check["sha"].as_str().unwrap();
        assert_eq!(git(path, &["rev-parse", "HEAD"]), tested);
        assert_eq!(evidence["check"]["sha"], tested);
        assert_eq!(
            evidence["check"]["stdout"],
            if idx == 0 { "73\n" } else { "74\n" }
        );
        assert_eq!(
            evidence["check"]["outcome"]["code"],
            if idx == 0 { 1 } else { 0 }
        );
        assert_ne!(
            path,
            Path::new(attempts[(idx * 3) + 2]["path"].as_str().unwrap())
        );
    }
    assert_ne!(checks[0]["sha"], checks[1]["sha"]);
    assert_eq!(
        fs::read_to_string(root.join("checkout.txt")).unwrap(),
        "72\n"
    );
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    let candidate = &detail["run"]["candidate"];
    let diff = result(
        &mut owner,
        json!({"type":"bot.team_run.open","run_id":run["id"],"diff":true}),
    )
    .await;
    assert!(diff["patch"].as_str().unwrap().contains("+74"));
    let mut accept = json!({
        "type":"bot.team_run.act","run_id":run["id"],"revision":detail["run"]["revision"],
        "request_id":"8154942c-16ee-4c65-b03a-5bdc822598e2",
        "action":{"kind":"accept","sha":checks[0]["sha"]}
    });
    assert!(owner.request(accept.clone()).await.get("error").is_some());
    accept["action"]["sha"] = candidate["sha"].clone();
    assert_eq!(result(&mut owner, accept).await["status"], "accepted");
}

#[tokio::test]
async fn dirty_or_uncommitted_delivery_never_launches_qa() {
    let home = TempDir::new("team-dirty");
    let (project, _) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let start = start_input(
        &mut owner,
        &home,
        &project,
        "Clear brief",
        "FAKE_TEAM_DIRTY=1",
    )
    .await;
    let run = result(&mut owner, start).await;
    let blocked = wait_for(&mut owner, &run, "needs_you").await;
    assert_eq!(blocked["attempts"].as_array().unwrap().len(), 2);
    assert!(blocked["run"]["note"].as_str().unwrap().contains("changes"));
    assert!(!home.path().join("qa.log").exists());
}

#[tokio::test]
async fn moved_delivery_cannot_be_accepted() {
    let home = TempDir::new("team-drift");
    let (project, _) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let input = start_input(&mut owner, &home, &project, "Clear brief", "").await;
    let run = result(&mut owner, input).await;
    let detail = wait_for(&mut owner, &run, "ready_for_review").await;
    assert_eq!(detail["attempts"].as_array().unwrap().len(), 4);
    let candidate = &detail["run"]["candidate"];
    let path = Path::new(candidate["path"].as_str().unwrap());
    git(
        path,
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=test@example.org",
            "commit",
            "--allow-empty",
            "-m",
            "Moved",
        ],
    );
    let reply = owner
        .request(json!({
            "type":"bot.team_run.act","run_id":run["id"],"revision":detail["run"]["revision"],
            "request_id":"8154942c-16ee-4c65-b03a-5bdc822598e2",
            "action":{"kind":"accept","sha":candidate["sha"]}
        }))
        .await;
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("verify a new run"),
        "{reply}"
    );
    let invalidated = wait_for(&mut owner, &run, "needs_you").await;
    assert_eq!(invalidated["run"]["candidate"]["sha"], candidate["sha"]);
}

#[tokio::test]
async fn restart_with_live_pm_does_not_replay_or_launch_dev() {
    let home = TempDir::new("team-cut");
    let (project, _) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let input = start_input(&mut owner, &home, &project, "WAIT_FOR_RESTART", "").await;
    let run = result(&mut owner, input.clone()).await;
    let pm_log = home.path().join("pm.log");
    tokio::time::timeout(Duration::from_secs(6), async {
        while !fs::read_to_string(&pm_log).is_ok_and(|text| text.contains("\"event\": \"prompt\""))
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    drop(owner);
    drop(daemon);
    fs::write(home.path().join("gate"), "").unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let detail = wait_for(&mut owner, &run, "interrupted").await;
    assert_eq!(detail["attempts"].as_array().unwrap().len(), 1);
    assert!(!detail["run"]["can_continue"].as_bool().unwrap());
    assert_eq!(result(&mut owner, input).await["status"], "interrupted");
    assert!(!home.path().join("dev.log").exists());
    assert_eq!(
        fs::read_to_string(pm_log)
            .unwrap()
            .matches("\"event\": \"prompt\"")
            .count(),
        1
    );
}

#[tokio::test]
async fn an_unavailable_check_is_recorded_and_the_next_invocation_is_not_run() {
    let home = TempDir::new("team-spawn");
    let (project, _) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let mut input = start_input(&mut owner, &home, &project, "Clear brief", "").await;
    input["input"]["checks"] = json!([
        {"program":"goko-nonexistent-team-executable","args":[]},
        {"program":"python3","args":["-c","raise RuntimeError('must not run')"]}
    ]);
    let run = result(&mut owner, input).await;
    let blocked = wait_for(&mut owner, &run, "needs_you").await;
    let row = &blocked["attempts"][2];
    let mut request = evidence_request(&run, row);
    let first = result(&mut owner, request.clone()).await;
    assert_eq!(first["check"]["outcome"]["kind"], "spawn_failed");
    assert_eq!(first["more_checks"], true);
    request["check_index"] = json!(1);
    let second = result(&mut owner, request).await;
    assert_eq!(second["check"]["outcome"]["kind"], "not_run");
    assert_eq!(second["check"]["stderr"], "");
}

#[tokio::test]
async fn unavailable_model_fails_before_sending_a_team_prompt() {
    let home = TempDir::new("team-model");
    let (project, _) = repo(&home);
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let input = start_input(&mut owner, &home, &project, "Clear brief", "").await;
    result(&mut owner, json!({
        "type":"bot.update", "bot_id":input["input"]["team"]["bots"]["pm"], "model":"unavailable"
    })).await;
    let run = result(&mut owner, input).await;
    let blocked = wait_for(&mut owner, &run, "needs_you").await;
    assert!(blocked["run"]["note"]
        .as_str()
        .unwrap()
        .contains("No team prompt was sent"));
    assert!(!fs::read_to_string(home.path().join("pm.log"))
        .unwrap()
        .contains("\"event\": \"prompt\""));
}
