#![cfg(unix)]

mod common;

use common::{Client, Daemon, TempDir};
use daemon::paths::Paths;
use serde_json::{json, Value};

async fn action(client: &mut Client, action: Value) -> Value {
    client
        .request(json!({"type":"bot.team_preset.act","action":action}))
        .await
}

async fn bots(client: &mut Client) -> Vec<Value> {
    client.request(json!({"type":"bot.list"})).await["result"]["bots"]
        .as_array()
        .unwrap()
        .clone()
}

async fn create(client: &mut Client, name: &str) -> String {
    let reply = client
        .request(json!({
            "type":"bot.create", "name":name, "purpose":"Review the checkout",
            "agent":{"id":"devin", "label":"Devin", "command":""},
            "extra_args":[], "permission_mode":"ask"
        }))
        .await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"]["id"].as_str().unwrap().to_owned()
}

fn role(bot_id: &str) -> Value {
    json!({"bot_id": bot_id, "name":"unused", "guidance":""})
}

fn member(bot_id: &str, role: &str) -> Value {
    json!({"bot_id": bot_id, "name":"unused", "role":role})
}

async fn presets(client: &mut Client) -> Vec<Value> {
    client.request(json!({"type":"bot.team_preset.list"})).await["result"]["presets"]
        .as_array()
        .unwrap()
        .clone()
}

fn member_ids(preset: &Value) -> Vec<&str> {
    preset["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["bot_id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn presets_are_portable_without_copying_launch_settings_or_bot_identity() {
    let sender = TempDir::new("team-send");
    let receiver = TempDir::new("team-receive");
    let _sender = Daemon::start(&sender);
    let _receiver = Daemon::start(&receiver);
    let mut a = common::connect(&Paths::at(sender.path()).unwrap()).await;
    let mut b = common::connect(&Paths::at(receiver.path()).unwrap()).await;
    let mut roster = json!({});
    for role in ["pm", "dev", "qa"] {
        let bot = a.request(json!({
            "type":"bot.create", "name":role, "purpose":"Review the checkout",
            "agent":{"id":"devin", "label":"Devin", "command":"PRIVATE_TOKEN=private nowhere"},
            "model":"deepseek-v4-flash-high", "permission_mode":"full-access", "extra_args":["private-arg"]
        })).await;
        assert!(bot.get("result").is_some(), "{bot}");
        roster[role] =
            json!({"bot_id":bot["result"]["id"],"name":"unused","guidance":"Check shipping"});
    }
    let saved = action(
        &mut a,
        json!({"kind":"save","name":"Bug fixes","roles":roster}),
    )
    .await;
    let second = action(
        &mut a,
        json!({"kind":"save","name":"Features","roles":roster}),
    )
    .await;
    assert!(second.get("result").is_some(), "{second}");
    let saved = &saved["result"];
    assert!(action(
        &mut a,
        json!({"kind":"remove","preset_id":saved["id"],"revision":0}),
    )
    .await
    .get("error")
    .is_some());
    let export = action(
        &mut a,
        json!({"kind":"export","preset_id":saved["id"],"revision":saved["revision"]}),
    )
    .await;
    let text = export["result"]["text"].as_str().unwrap();
    assert_eq!(export["result"]["omitted_launch"], true);
    for forbidden in ["private", "home_path", "full-access", "bot_id", "command"] {
        assert!(!text.contains(forbidden), "{text}");
    }
    let preview = action(&mut b, json!({"kind":"preview_import","text":text})).await;
    assert!(bots(&mut b).await.is_empty());
    assert_eq!(
        preview["result"]["modes"],
        json!({"pm":"read-only","dev":"accept-edits","qa":"read-only"})
    );
    let mut confirm = json!({"kind":"confirm_import","request_id":"90642651-17c6-407a-881e-444c6093f169","team":preview["result"]["team"]});
    let saved = action(&mut b, confirm.clone()).await;
    assert!(saved.get("result").is_some(), "{saved}");
    assert_eq!(
        action(&mut b, confirm.clone()).await["result"],
        saved["result"]
    );
    assert_ne!(
        saved["result"]["roles"]["dev"]["bot_id"],
        roster["dev"]["bot_id"]
    );
    assert_eq!(bots(&mut b).await.len(), 3);
    assert!(!receiver.path().join("bot-team-worktrees").exists());
    for bot in bots(&mut b).await {
        let chat = b
            .request(json!({"type":"bot.chat.open","bot_id":bot["bot"]["id"]}))
            .await;
        assert_eq!(chat["result"]["messages"], json!([]), "{chat}");
    }
    confirm["request_id"] = json!("b7aec61c-4870-47c3-8478-66120aa9fc51");
    assert!(action(&mut b, confirm).await.get("error").is_some());
    assert_eq!(bots(&mut b).await.len(), 3);
    for text in [
        "{".to_owned(),
        text.replacen("\"version\": 1", "\"version\": 2", 1),
        text.replacen("\"version\": 1", "\"version\": 1, \"version\": 1", 1),
        text.replacen("\"version\": 1", "\"version\": 1, \"command\": \"nope\"", 1),
        text.replace("\"pm\":", "\"missing_pm\":"),
        text.replace("\"devin\"", "\"missing-agent\""),
        text.replace("\"deepseek-v4-flash-high\"", "\"invalid\\u0000model\""),
        text.replacen(
            "\"purpose\":",
            "\"permissions\":\"full-access\",\"purpose\":",
            1,
        ),
        " ".repeat(64 * 1024 + 1),
    ] {
        assert!(action(&mut b, json!({"kind":"preview_import","text":text}))
            .await
            .get("error")
            .is_some());
    }
    let deleted = b.request(json!({"type":"bot.delete", "bot_id":saved["result"]["roles"]["pm"]["bot_id"],"delete_home":false})).await;
    assert!(deleted.get("result").is_some(), "{deleted}");
    let listed = b.request(json!({"type":"bot.team_preset.list"})).await;
    assert_eq!(listed["result"]["presets"][0]["missing"], json!(["pm"]));
    let removed = action(
        &mut b,
        json!({"kind":"remove","preset_id":saved["result"]["id"],"revision":1}),
    )
    .await;
    assert!(removed.get("result").is_some(), "{removed}");
    assert_eq!(bots(&mut b).await.len(), 2);
}

#[tokio::test]
async fn a_preset_saved_without_members_lists_its_three_role_bots() {
    let home = TempDir::new("team-roles");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let dev = create(&mut client, "Developer").await;
    let qa = create(&mut client, "Reviewer").await;
    let saved = action(
        &mut client,
        json!({
            "kind":"save", "name":"Checkout",
            "roles":{"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)}
        }),
    )
    .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let listed = presets(&mut client).await;
    let preset = &listed[0]["preset"];
    assert_eq!(member_ids(preset), [pm.as_str(), dev.as_str(), qa.as_str()]);
    let names: Vec<_> = preset["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Planner", "Developer", "Reviewer"]);
    assert!(preset["members"][0].get("role").is_none());
    assert!(preset.get("instructions").is_none());
}

#[tokio::test]
async fn a_five_member_team_round_trips_through_the_list() {
    let home = TempDir::new("team-five");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let dev = create(&mut client, "Developer").await;
    let qa = create(&mut client, "Reviewer").await;
    let observer = create(&mut client, "Observer").await;
    let scribe = create(&mut client, "Scribe").await;
    let instructions = "Keep the checkout green.\nAsk before large changes.";
    let saved = action(
        &mut client,
        json!({
            "kind":"save", "name":"Checkout",
            "roles":{"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)},
            "members":[
                member(&pm, "leads the team"),
                member(&dev, "writes the fix"),
                member(&qa, "checks the fix"),
                member(&observer, "watches the checkout"),
                member(&scribe, "writes notes"),
            ],
            "instructions":instructions
        }),
    )
    .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let listed = presets(&mut client).await;
    let preset = &listed[0]["preset"];
    assert_eq!(
        member_ids(preset),
        [
            pm.as_str(),
            dev.as_str(),
            qa.as_str(),
            observer.as_str(),
            scribe.as_str()
        ]
    );
    let roles: Vec<_> = preset["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "leads the team",
            "writes the fix",
            "checks the fix",
            "watches the checkout",
            "writes notes"
        ]
    );
    assert_eq!(preset["instructions"], instructions);
}

#[tokio::test]
async fn invalid_members_and_instructions_are_refused() {
    let home = TempDir::new("team-invalid");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let dev = create(&mut client, "Developer").await;
    let qa = create(&mut client, "Reviewer").await;
    let observer = create(&mut client, "Observer").await;
    let roles = json!({"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)});
    let cases = [
        (
            "duplicate member",
            json!({"kind":"save","name":"Duplicate","roles":roles,"members":[
                member(&pm, ""), member(&dev, ""), member(&qa, ""), member(&pm, "")
            ]}),
            "only once",
        ),
        (
            "lead not a member",
            json!({"kind":"save","name":"No lead","roles":roles,"members":[
                member(&dev, ""), member(&qa, "")
            ]}),
            "must be team members",
        ),
        (
            "dev equals qa",
            json!({"kind":"save","name":"Same role","roles":{
                "pm":role(&pm),"dev":role(&dev),"qa":role(&dev)
            },"members":[member(&pm, ""), member(&dev, "")]}),
            "distinct",
        ),
        (
            "long instructions",
            json!({"kind":"save","name":"Long notes","roles":roles,"instructions":"x".repeat(2049)}),
            "2 KiB",
        ),
        (
            "long member role",
            json!({"kind":"save","name":"Long role","roles":roles,"members":[
                member(&pm, ""), member(&dev, ""), member(&qa, ""),
                member(&observer, &"r".repeat(201))
            ]}),
            "200 bytes",
        ),
    ];
    for (label, case, expected) in cases {
        let reply = action(&mut client, case).await;
        let message = reply["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(expected), "{label}: {reply}");
    }
    assert!(presets(&mut client).await.is_empty());
}

#[tokio::test]
async fn a_chat_only_team_saves_but_cannot_export_or_start_a_run() {
    let home = TempDir::new("team-chat-only");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let saved = action(
        &mut client,
        json!({
            "kind":"save", "name":"Chat only",
            "roles":{"pm":role(&pm),"dev":role(""),"qa":role("")}
        }),
    )
    .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let listed = presets(&mut client).await;
    assert_eq!(listed[0]["missing"], json!(["dev", "qa"]));
    assert_eq!(member_ids(&listed[0]["preset"]), [pm.as_str()]);
    let export = action(
        &mut client,
        json!({"kind":"export","preset_id":saved["result"]["id"],"revision":saved["result"]["revision"]}),
    )
    .await;
    assert!(export.get("error").is_some(), "{export}");
    let run = client
        .request(json!({
            "type":"bot.team_run.start",
            "input":{
                "request_id":"1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
                "project_id":"unused", "base_ref":"refs/heads/main",
                "team":{
                    "kind":"preset",
                    "preset_id":saved["result"]["id"],
                    "revision":saved["result"]["revision"]
                },
                "brief":"Fix the checkout",
                "checks":[{"program":"python3","args":[]}]
            }
        }))
        .await;
    assert!(run.get("error").is_some(), "{run}");
    assert!(
        run["error"]["message"]
            .as_str()
            .unwrap()
            .contains("assign a lead, Dev and QA"),
        "{run}"
    );
}

#[tokio::test]
async fn deleted_members_leave_the_team_and_a_deleted_role_is_missing() {
    let home = TempDir::new("team-delete");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let dev = create(&mut client, "Developer").await;
    let qa = create(&mut client, "Reviewer").await;
    let observer = create(&mut client, "Observer").await;
    let scribe = create(&mut client, "Scribe").await;
    let saved = action(
        &mut client,
        json!({
            "kind":"save", "name":"Checkout",
            "roles":{"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)},
            "members":[
                member(&pm, ""), member(&dev, ""), member(&qa, ""),
                member(&observer, ""), member(&scribe, "")
            ]
        }),
    )
    .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let deleted = client
        .request(json!({"type":"bot.delete","bot_id":observer,"delete_home":false}))
        .await;
    assert!(deleted.get("result").is_some(), "{deleted}");
    let listed = presets(&mut client).await;
    assert_eq!(
        member_ids(&listed[0]["preset"]),
        [pm.as_str(), dev.as_str(), qa.as_str(), scribe.as_str()]
    );
    assert_eq!(listed[0]["missing"], json!([]));
    let deleted = client
        .request(json!({"type":"bot.delete","bot_id":dev,"delete_home":false}))
        .await;
    assert!(deleted.get("result").is_some(), "{deleted}");
    let listed = presets(&mut client).await;
    assert_eq!(
        member_ids(&listed[0]["preset"]),
        [pm.as_str(), qa.as_str(), scribe.as_str()]
    );
    assert_eq!(listed[0]["missing"], json!(["dev"]));
}

#[tokio::test]
async fn export_keeps_the_v1_three_role_file_and_reports_omitted_team_fields() {
    let home = TempDir::new("team-export-fields");
    let _daemon = Daemon::start(&home);
    let mut client = common::connect(&Paths::at(home.path()).unwrap()).await;
    let pm = create(&mut client, "Planner").await;
    let dev = create(&mut client, "Developer").await;
    let qa = create(&mut client, "Reviewer").await;
    let observer = create(&mut client, "Observer").await;
    let scribe = create(&mut client, "Scribe").await;
    let saved = action(
        &mut client,
        json!({
            "kind":"save", "name":"Checkout",
            "roles":{"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)},
            "members":[
                member(&pm, "leads the team"),
                member(&dev, "writes the fix"),
                member(&qa, "checks the fix"),
                member(&observer, "watches the checkout"),
                member(&scribe, "writes notes")
            ],
            "instructions":"Keep the checkout green."
        }),
    )
    .await;
    assert!(saved.get("result").is_some(), "{saved}");
    let export = action(
        &mut client,
        json!({"kind":"export","preset_id":saved["result"]["id"],"revision":saved["result"]["revision"]}),
    )
    .await;
    assert!(export.get("result").is_some(), "{export}");
    assert_eq!(export["result"]["omitted_team_fields"], true);
    let text = export["result"]["text"].as_str().unwrap();
    for omitted in [
        "Observer",
        "Scribe",
        "watches the checkout",
        "writes notes",
        "Keep the checkout green.",
    ] {
        assert!(!text.contains(omitted), "{text}");
    }
    assert!(!text.contains("members"), "{text}");
    assert!(!text.contains("instructions"), "{text}");
    let plain = action(
        &mut client,
        json!({
            "kind":"save", "name":"Plain",
            "roles":{"pm":role(&pm),"dev":role(&dev),"qa":role(&qa)}
        }),
    )
    .await;
    assert!(plain.get("result").is_some(), "{plain}");
    let export = action(
        &mut client,
        json!({"kind":"export","preset_id":plain["result"]["id"],"revision":plain["result"]["revision"]}),
    )
    .await;
    assert!(export.get("result").is_some(), "{export}");
    assert_eq!(export["result"]["omitted_team_fields"], false);
}
