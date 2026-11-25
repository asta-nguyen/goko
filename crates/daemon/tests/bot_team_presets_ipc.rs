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
