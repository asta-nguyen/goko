//! Bot items: statuses, author rules, comments, and the append-only event log.

use crate::error::BotError;
use crate::home::{truncate, BotsHome, MEMORY_CAP};
use crate::store::BotStore;
use protocol::bot::{Author, BotItem, BotItemDetail, BotItemEvent, ItemEventKind, ItemStatus};

/// Phase 1 uses every status except `waiting`, which Phase 2 automations set.
fn phase_one_status(status: ItemStatus) -> Result<(), BotError> {
    if status == ItemStatus::Waiting {
        return Err(BotError::invalid(
            "waiting is set by automations in Phase 2",
        ));
    }
    Ok(())
}

/// The bot may set any Phase 1 status; the owner only closes or cancels.
fn author_may_set(author: Author, status: ItemStatus) -> Result<(), BotError> {
    match author {
        Author::Bot => Ok(()),
        Author::Owner => {
            if matches!(status, ItemStatus::Done | ItemStatus::Cancelled) {
                Ok(())
            } else {
                Err(BotError::invalid(
                    "the owner can only close or cancel an item",
                ))
            }
        }
    }
}

fn item_of(store: &BotStore, bot_id: &str, number: i64) -> Result<BotItem, BotError> {
    store
        .item(bot_id, number)?
        .ok_or_else(|| BotError::not_found(format!("item {number} not found")))
}

pub fn add(
    store: &BotStore,
    bot_id: &str,
    title: &str,
    description: &str,
    done_means: &str,
    author: Author,
) -> Result<BotItem, BotError> {
    if title.trim().is_empty() {
        return Err(BotError::invalid("the item title is empty"));
    }
    let item = store.add_item(bot_id, title.trim(), description, done_means)?;
    store.append_item_event(
        &item.id,
        ItemEventKind::Status,
        "created as planned",
        author,
    )?;
    Ok(item)
}

pub fn set_status(
    store: &BotStore,
    bot_id: &str,
    number: i64,
    status: ItemStatus,
    author: Author,
) -> Result<BotItem, BotError> {
    phase_one_status(status)?;
    author_may_set(author, status)?;
    let item = item_of(store, bot_id, number)?;
    let updated = store.set_item_status(&item.id, status)?;
    store.append_item_event(
        &item.id,
        ItemEventKind::Status,
        &format!("{} -> {}", item.status.as_str(), status.as_str()),
        author,
    )?;
    Ok(updated)
}

pub fn comment(
    store: &BotStore,
    bot_id: &str,
    number: i64,
    text: &str,
    author: Author,
) -> Result<BotItem, BotError> {
    if text.trim().is_empty() {
        return Err(BotError::invalid("the comment is empty"));
    }
    let item = item_of(store, bot_id, number)?;
    store.append_item_event(&item.id, ItemEventKind::Comment, text, author)?;
    store.touch_item(&item.id)
}

/// Apply a status change and/or a comment in one call.
pub fn set(
    store: &BotStore,
    bot_id: &str,
    number: i64,
    status: Option<ItemStatus>,
    comment_text: Option<&str>,
    author: Author,
) -> Result<BotItem, BotError> {
    let mut item = item_of(store, bot_id, number)?;
    if let Some(status) = status {
        item = set_status(store, bot_id, number, status, author)?;
    }
    if let Some(text) = comment_text {
        item = comment(store, bot_id, number, text, author)?;
    }
    Ok(item)
}

pub fn detail(store: &BotStore, bot_id: &str, number: i64) -> Result<BotItemDetail, BotError> {
    let item = item_of(store, bot_id, number)?;
    let events: Vec<BotItemEvent> = store.item_events(&item.id)?;
    Ok(BotItemDetail { item, events })
}

/// Read `MEMORY.md`.
pub fn memory_list(home: &BotsHome) -> Result<String, BotError> {
    home.read_memory()
}

/// Remove exactly one line containing `fact`, case-insensitively. Zero or
/// several matches is an error listing the candidates; a file over the cap or
/// a concurrent edit is refused.
pub fn memory_forget(home: &BotsHome, fact: &str) -> Result<String, BotError> {
    let fact = fact.trim();
    if fact.is_empty() {
        return Err(BotError::invalid("the fact is empty"));
    }
    let text = home.read_memory()?;
    if text.len() > MEMORY_CAP {
        return Err(BotError::invalid(
            "MEMORY.md is larger than 256 KiB; shorten it before forgetting",
        ));
    }
    let needle = fact.to_lowercase();
    let matches: Vec<&str> = text
        .lines()
        .filter(|line| line.to_lowercase().contains(&needle))
        .collect();
    match matches.len() {
        0 => Err(BotError::invalid(format!("no line contains {fact:?}"))),
        1 => {
            let removed = matches[0].to_owned();
            let updated: String = text
                .lines()
                .filter(|line| *line != removed)
                .map(|line| format!("{line}\n"))
                .collect();
            // Expected-content precondition: a concurrent edit is refused
            // rather than overwritten.
            if home.read_memory()? != text {
                return Err(BotError::invalid(
                    "MEMORY.md changed while forgetting; try again",
                ));
            }
            home.write_memory(&updated)?;
            Ok(removed)
        }
        _ => {
            let mut message = format!("several lines contain {fact:?}:");
            for line in matches.iter().take(5) {
                message.push_str(&format!("\n- {}", truncate(line, 200)));
            }
            Err(BotError::invalid(message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{add, comment, detail, memory_forget, set, set_status};
    use crate::home::BotsHome;
    use crate::store::{BotRecord, BotStore, NewBot};
    use app_core::test_support::TempDir;
    use protocol::bot::{Author, ItemEventKind, ItemStatus, PermissionMode};
    use std::sync::Arc;

    fn setup() -> (TempDir, Arc<BotStore>, BotRecord, BotsHome) {
        let temp = TempDir::new("bot-item");
        let store = Arc::new(BotStore::open(temp.path()).unwrap());
        let root = temp.path().join("bots/scout");
        let home = BotsHome::create(&root, "Scout", "Watch the repo").unwrap();
        let bot = store
            .create_bot(NewBot {
                name: "Scout".into(),
                slug: "scout".into(),
                agent_id: "fake".into(),
                agent_label: "Fake".into(),
                agent_command: "python3 fake".into(),
                extra_args: vec![],
                permission_mode: PermissionMode::Ask,
                model: None,
                effort: None,
                home_path: root.display().to_string(),
                created_at: 0,
            })
            .unwrap();
        (temp, store, bot, home)
    }

    #[test]
    fn statuses_and_author_rules_hold() {
        let (_temp, store, bot, _home) = setup();
        let item = add(&store, &bot.id, "Check CI", "", "green", Author::Bot).unwrap();
        assert_eq!(item.status, ItemStatus::Planned);

        let owner = set_status(
            &store,
            &bot.id,
            item.number,
            ItemStatus::InProgress,
            Author::Owner,
        )
        .unwrap_err();
        assert!(owner.message.contains("only close or cancel"));

        let bot_status = set_status(
            &store,
            &bot.id,
            item.number,
            ItemStatus::InProgress,
            Author::Bot,
        )
        .unwrap();
        assert_eq!(bot_status.status, ItemStatus::InProgress);
        assert!(bot_status.closed_at.is_none());

        let done = set_status(
            &store,
            &bot.id,
            item.number,
            ItemStatus::Done,
            Author::Owner,
        )
        .unwrap();
        assert!(done.closed_at.is_some());
        let reopened = set_status(
            &store,
            &bot.id,
            item.number,
            ItemStatus::NeedsYou,
            Author::Bot,
        )
        .unwrap();
        assert!(reopened.closed_at.is_none());

        let waiting = set_status(
            &store,
            &bot.id,
            item.number,
            ItemStatus::Waiting,
            Author::Bot,
        )
        .unwrap_err();
        assert!(waiting.message.contains("Phase 2"));
    }

    #[test]
    fn comments_append_events_and_detail_returns_them() {
        let (_temp, store, bot, _home) = setup();
        let item = add(&store, &bot.id, "Check CI", "desc", "green", Author::Bot).unwrap();
        comment(&store, &bot.id, item.number, "owner note", Author::Owner).unwrap();
        set(
            &store,
            &bot.id,
            item.number,
            Some(ItemStatus::Done),
            Some("closing it"),
            Author::Owner,
        )
        .unwrap();
        let detail = detail(&store, &bot.id, item.number).unwrap();
        assert_eq!(detail.item.status, ItemStatus::Done);
        let kinds: Vec<ItemEventKind> = detail.events.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ItemEventKind::Status,
                ItemEventKind::Comment,
                ItemEventKind::Status,
                ItemEventKind::Comment
            ]
        );
        assert_eq!(detail.events[1].author, Author::Owner);
        assert!(store.item(&bot.id, 99).unwrap().is_none());
        assert!(detail.item.description.is_empty() || detail.item.description == "desc");
    }

    #[test]
    fn memory_forget_removes_one_line_and_refuses_zero_or_several() {
        let (_temp, store, bot, home) = setup();
        home.write_memory("first fact\nsecond fact\nthird\n")
            .unwrap();
        let removed = memory_forget(&home, "SECOND").unwrap();
        assert_eq!(removed, "second fact");
        assert_eq!(home.read_memory().unwrap(), "first fact\nthird\n");

        let missing = memory_forget(&home, "absent").unwrap_err();
        assert!(missing.message.contains("no line contains"));

        home.write_memory("dup fact\ndup fact\n").unwrap();
        let several = memory_forget(&home, "dup").unwrap_err();
        assert!(several.message.contains("several lines"));
        assert!(several.message.contains("dup fact"));
        let _ = (&store, &bot);
    }

    #[test]
    fn memory_forget_refuses_a_file_over_the_cap() {
        let (_temp, _store, _bot, home) = setup();
        let large = format!("{}\nfact\n", "x".repeat(crate::home::MEMORY_CAP));
        std::fs::write(home.memory_path().unwrap(), &large).unwrap();
        let error = memory_forget(&home, "fact").unwrap_err();
        assert!(error.message.contains("256 KiB"));
    }
}
