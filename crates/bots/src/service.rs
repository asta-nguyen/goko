//! The bot service the daemon owns: bots, chats, items, and memory.

use crate::capability::{BotCaller, CapabilityRegistry};
use crate::chat::ChatManager;
use crate::error::BotError;
use crate::home::{free_slug, BotsHome, MEMORY_CAP};
use crate::preamble;
use crate::store::{BotRecord, BotStore, ItemEventRecord, ItemRecord, MessageRecord};
use protocol::bot::{
    BotChat, BotChatInfo, BotCliStatus, BotCreate, BotHistory, BotInfo, BotItem, BotItemDetail,
    BotItemEvent, BotItemStatus, BotListEntry, BotMessage, BotPermissionMode, BotUpdate,
};
use protocol::message::Event;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

pub struct BotService {
    store: Arc<BotStore>,
    home: BotsHome,
    chats: ChatManager,
    capabilities: Arc<CapabilityRegistry>,
    events: broadcast::Sender<Event>,
}

impl BotService {
    /// Open `bot.db` and the bot homes under `goko_home`.
    pub fn open(goko_home: &Path, cli: PathBuf) -> Result<Self, BotError> {
        let store = Arc::new(BotStore::open(&goko_home.join("bot.db"))?);
        let home = BotsHome::new(goko_home.join("bots"));
        let capabilities = Arc::new(CapabilityRegistry::new());
        let (events, _) = broadcast::channel(256);
        let chats = ChatManager::new(
            Arc::clone(&store),
            home.clone(),
            Arc::clone(&capabilities),
            events.clone(),
            goko_home.to_path_buf(),
            cli,
        );
        let service = Self {
            store,
            home,
            chats,
            capabilities,
            events,
        };
        service.mark_interrupted()?;
        Ok(service)
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn authenticate(&self, token: &str) -> Option<BotCaller> {
        self.capabilities.authenticate(token)
    }

    pub fn list(&self) -> Result<Vec<BotListEntry>, BotError> {
        let mut entries = Vec::new();
        for bot in self.store.bots()? {
            let chat = self
                .store
                .home_chat(&bot.id)?
                .ok_or_else(|| BotError::internal("the bot has no Home chat"))?;
            let (turn, open) = self.chats.snapshot(&bot.id, &chat.id)?;
            let needs_you = self.store.needs_you_count(&bot.id)? + open;
            entries.push(BotListEntry {
                bot: self.info(&bot),
                turn,
                needs_you,
                last_activity_at: chat.updated_at,
            });
        }
        Ok(entries)
    }

    pub fn create(&self, params: BotCreate) -> Result<BotInfo, BotError> {
        crate::home::validate_name_purpose(&params.name, &params.purpose)?;
        if self.store.bot_by_name(params.name.trim())?.is_some() {
            return Err(BotError::conflict(format!(
                "a bot named '{}' already exists",
                params.name.trim()
            )));
        }
        app_core::acp::parse_command(&params.agent.command)
            .map_err(|error| BotError::invalid(error.message))?;
        let bots = self.store.bots()?;
        let slug = free_slug(&params.name, |candidate| {
            bots.iter().any(|bot| bot.slug == candidate)
        });
        let now = now_ms();
        let record = BotRecord {
            id: uuid::Uuid::new_v4().to_string(),
            name: params.name.trim().to_owned(),
            slug: slug.clone(),
            agent_id: params.agent.id,
            agent_label: params.agent.label,
            agent_command: params.agent.command,
            extra_args: params.extra_args,
            permission_mode: params.permission_mode.as_str().to_owned(),
            paused: false,
            home_path: self.home.path(&slug).display().to_string(),
            chat_id: uuid::Uuid::new_v4().to_string(),
            created_at: now,
            updated_at: now,
        };
        let home = self.home.create(&slug, &record.name, &params.purpose)?;
        let result = (|| {
            self.store.create_bot(&record, "Home")?;
            self.write_agent_files(&record)?;
            Ok(self.info(&record))
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(home);
        }
        result
    }

    pub fn update(&self, bot_id: &str, params: BotUpdate) -> Result<BotInfo, BotError> {
        let mut record = self
            .store
            .bot(bot_id)?
            .ok_or_else(|| BotError::not_found("the bot was not found"))?;
        let old_name = record.name.clone();
        let old_purpose = self.home.read_soul(&record.slug).unwrap_or_default();
        if let Some(name) = params.name {
            let name = name.trim().to_owned();
            if name != record.name {
                if self.store.bot_by_name(&name)?.is_some() {
                    return Err(BotError::conflict(format!(
                        "a bot named '{name}' already exists"
                    )));
                }
                crate::home::validate_name_purpose(&name, "")?;
                record.name = name;
            }
        }
        let mut purpose = old_purpose.clone();
        if let Some(text) = params.purpose {
            crate::home::validate_name_purpose(&record.name, &text)?;
            purpose = text;
        }
        if let Some(agent) = params.agent {
            app_core::acp::parse_command(&agent.command)
                .map_err(|error| BotError::invalid(error.message))?;
            record.agent_id = agent.id;
            record.agent_label = agent.label;
            record.agent_command = agent.command;
        }
        if let Some(args) = params.extra_args {
            record.extra_args = args;
        }
        if let Some(mode) = params.permission_mode {
            record.permission_mode = mode.as_str().to_owned();
        }
        if let Some(paused) = params.paused {
            record.paused = paused;
        }
        record.updated_at = now_ms();
        self.store.update_bot(&record)?;
        if record.name != old_name || purpose != old_purpose {
            let soul = format!("# {}\n\n{}\n", record.name, purpose.trim());
            self.home.write_soul(&record.slug, &soul)?;
        }
        self.write_agent_files(&record)?;
        Ok(self.info(&record))
    }

    pub fn delete(&self, bot_id: &str, delete_home: bool) -> Result<(), BotError> {
        let record = self
            .store
            .bot(bot_id)?
            .ok_or_else(|| BotError::not_found("the bot was not found"))?;
        let chat = self.store.home_chat(bot_id)?;
        if let Some(chat) = &chat {
            let _ = self.chats.cancel(bot_id, &chat.id);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        if delete_home {
            self.home.remove(&record.slug)?;
        }
        self.store.delete_bot(bot_id)?;
        Ok(())
    }

    pub fn open_chat(&self, bot_id: &str) -> Result<BotChat, BotError> {
        self.bot(bot_id)?;
        let chat = self
            .store
            .home_chat(bot_id)?
            .ok_or_else(|| BotError::internal("the bot has no Home chat"))?;
        let messages = self.store.messages(&chat.id, None, 100)?;
        let (turn, _) = self.chats.snapshot(bot_id, &chat.id)?;
        Ok(BotChat {
            chat: chat_info(&chat),
            messages: messages.iter().map(message).collect(),
            turn,
        })
    }

    pub fn history(
        &self,
        bot_id: &str,
        chat_id: &str,
        before_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<BotHistory, BotError> {
        let bot = self.bot(bot_id)?;
        let chat = self
            .store
            .chat(chat_id)?
            .ok_or_else(|| BotError::not_found("the chat was not found"))?;
        if chat.bot_id != bot.id {
            return Err(BotError::not_found("the chat was not found"));
        }
        let limit = limit.unwrap_or(100).clamp(1, 500);
        let messages = self.store.messages(chat_id, before_seq, limit + 1)?;
        let has_more = messages.len() > limit;
        let messages = if has_more {
            messages[messages.len() - limit..].to_vec()
        } else {
            messages
        };
        Ok(BotHistory {
            messages: messages.iter().map(message).collect(),
            has_more,
        })
    }

    pub fn send(&self, bot_id: &str, chat_id: &str, text: &str) -> Result<String, BotError> {
        let bot = self.bot(bot_id)?;
        let chat = self
            .store
            .chat(chat_id)?
            .ok_or_else(|| BotError::not_found("the chat was not found"))?;
        if chat.bot_id != bot.id {
            return Err(BotError::not_found("the chat was not found"));
        }
        self.chats.send(bot_id, chat_id, text)
    }

    pub fn cancel(&self, bot_id: &str, chat_id: &str) -> Result<(), BotError> {
        self.chats.cancel(bot_id, chat_id)
    }

    pub fn answer_permission(
        &self,
        bot_id: &str,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
    ) -> Result<(), BotError> {
        self.chats
            .answer_permission(bot_id, chat_id, request_id, option_id)
    }

    pub fn items(&self, bot_id: &str, include_closed: bool) -> Result<Vec<BotItem>, BotError> {
        let bot = self.bot(bot_id)?;
        Ok(self
            .store
            .items(&bot.id, include_closed)?
            .iter()
            .map(item)
            .collect())
    }

    pub fn item_detail(&self, bot_id: &str, number: i64) -> Result<BotItemDetail, BotError> {
        let bot = self.bot(bot_id)?;
        let item = self
            .store
            .item(&bot.id, number)?
            .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))?;
        let events = self.store.item_events(&item.id)?;
        Ok(BotItemDetail {
            item: item_of(&item),
            events: events.iter().map(item_event).collect(),
        })
    }

    pub fn add_item(
        &self,
        bot_id: &str,
        title: &str,
        description: Option<&str>,
        done_means: Option<&str>,
    ) -> Result<BotItem, BotError> {
        let bot = self.bot(bot_id)?;
        if title.trim().is_empty() {
            return Err(BotError::invalid("the item title is empty"));
        }
        let item = self.store.add_item(
            &bot.id,
            title.trim(),
            description.unwrap_or_default(),
            done_means.unwrap_or_default(),
        )?;
        self.emit(Event::BotItemUpdated {
            item: item_of(&item),
        });
        Ok(item_of(&item))
    }

    pub fn set_item(
        &self,
        bot_id: &str,
        number: i64,
        status: Option<BotItemStatus>,
        comment: Option<&str>,
        author: &str,
    ) -> Result<BotItem, BotError> {
        let bot = self.bot(bot_id)?;
        let mut item = self
            .store
            .item(&bot.id, number)?
            .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))?;
        if let Some(status) = status {
            if author == "owner"
                && !matches!(status, BotItemStatus::Done | BotItemStatus::Cancelled)
            {
                return Err(BotError::invalid(
                    "the owner can only close or cancel an item",
                ));
            }
            item = self
                .store
                .set_item_status(&bot.id, number, status.as_str(), author)?;
        }
        if let Some(comment) = comment.filter(|text| !text.trim().is_empty()) {
            self.store
                .add_item_event(&item.id, "comment", comment.trim(), author)?;
            item = self
                .store
                .item(&bot.id, number)?
                .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))?;
        }
        self.emit(Event::BotItemUpdated {
            item: item_of(&item),
        });
        Ok(item_of(&item))
    }

    pub fn comment_item(
        &self,
        bot_id: &str,
        number: i64,
        text: &str,
        author: &str,
    ) -> Result<BotItem, BotError> {
        let bot = self.bot(bot_id)?;
        let item = self
            .store
            .item(&bot.id, number)?
            .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))?;
        if text.trim().is_empty() {
            return Err(BotError::invalid("the comment is empty"));
        }
        self.store
            .add_item_event(&item.id, "comment", text.trim(), author)?;
        let item = self
            .store
            .item(&bot.id, number)?
            .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))?;
        self.emit(Event::BotItemUpdated {
            item: item_of(&item),
        });
        Ok(item_of(&item))
    }

    pub fn memory_list(&self, bot_id: &str) -> Result<String, BotError> {
        let bot = self.bot(bot_id)?;
        self.home.read_memory(&bot.slug)
    }

    pub fn memory_forget(&self, bot_id: &str, fact: &str) -> Result<String, BotError> {
        let bot = self.bot(bot_id)?;
        let text = self.home.read_memory(&bot.slug)?;
        if text.len() > MEMORY_CAP {
            return Err(BotError::invalid("MEMORY.md is over 256 KiB"));
        }
        let needle = fact.trim().to_lowercase();
        if needle.is_empty() {
            return Err(BotError::invalid("the fact is empty"));
        }
        let matches: Vec<&str> = text
            .lines()
            .filter(|line| line.to_lowercase().contains(&needle))
            .collect();
        if matches.len() != 1 {
            return Err(BotError::invalid(format!(
                "the fact matched {} lines; make it more specific",
                matches.len()
            )));
        }
        let removed = matches[0].to_owned();
        let next: String = text
            .lines()
            .filter(|line| *line != removed)
            .map(|line| format!("{line}\n"))
            .collect();
        if !self.home.replace_memory(&bot.slug, &text, &next)? {
            return Err(BotError::conflict("MEMORY.md changed while forgetting"));
        }
        Ok(removed)
    }

    pub fn cli_status(&self, caller: &BotCaller) -> Result<BotCliStatus, BotError> {
        let bot = self.bot(&caller.bot_id)?;
        Ok(BotCliStatus {
            bot: self.info(&bot),
            chat_id: caller.chat_id.clone(),
            turn_id: caller.turn_id.clone(),
        })
    }

    pub async fn shutdown(&self) {
        self.chats.shutdown().await;
    }

    fn bot(&self, bot_id: &str) -> Result<BotRecord, BotError> {
        self.store
            .bot(bot_id)?
            .ok_or_else(|| BotError::not_found("the bot was not found"))
    }

    fn info(&self, record: &BotRecord) -> BotInfo {
        BotInfo {
            id: record.id.clone(),
            name: record.name.clone(),
            slug: record.slug.clone(),
            agent_id: record.agent_id.clone(),
            agent_label: record.agent_label.clone(),
            extra_args: record.extra_args.clone(),
            permission_mode: permission_mode(&record.permission_mode),
            paused: record.paused,
            home_path: record.home_path.clone(),
            chat_id: record.chat_id.clone(),
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }

    fn write_agent_files(&self, record: &BotRecord) -> Result<(), BotError> {
        let soul = self.home.read_soul(&record.slug).unwrap_or_default();
        let memory = self
            .home
            .read_memory_capped(&record.slug, crate::home::PREAMBLE_MEMORY_CAP)
            .unwrap_or_default();
        let text = preamble::compose(record, &soul, &memory);
        preamble::write_agent_files(&self.home, &record.slug, &text)
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// A turn that was running when the daemon stopped has no `turn` message;
    /// mark it so the chat reads as interrupted.
    fn mark_interrupted(&self) -> Result<(), BotError> {
        for bot in self.store.bots()? {
            let Some(chat) = self.store.home_chat(&bot.id)? else {
                continue;
            };
            if self.store.latest_turn(&chat.id)?.is_some() {
                continue;
            }
            if self.store.messages(&chat.id, None, 1)?.is_empty() {
                continue;
            }
            let _ = self.store.append_message(
                &chat.id,
                "system",
                "turn",
                &json!({ "status": "interrupted" }),
            );
        }
        Ok(())
    }
}

fn permission_mode(value: &str) -> BotPermissionMode {
    match value {
        "auto" => BotPermissionMode::Auto,
        "read-only" => BotPermissionMode::ReadOnly,
        _ => BotPermissionMode::Ask,
    }
}

fn chat_info(chat: &crate::store::ChatRecord) -> BotChatInfo {
    BotChatInfo {
        id: chat.id.clone(),
        bot_id: chat.bot_id.clone(),
        title: chat.title.clone(),
        kind: chat.kind.clone(),
        created_at: chat.created_at,
        updated_at: chat.updated_at,
    }
}

fn message(record: &MessageRecord) -> BotMessage {
    BotMessage {
        id: record.id.clone(),
        seq: record.seq,
        role: record.role.clone(),
        kind: record.kind.clone(),
        body: record.body.clone(),
        created_at: record.created_at,
    }
}

fn item_of(record: &ItemRecord) -> BotItem {
    item(record)
}

fn item(record: &ItemRecord) -> BotItem {
    BotItem {
        id: record.id.clone(),
        number: record.number,
        title: record.title.clone(),
        description: record.description.clone(),
        done_means: record.done_means.clone(),
        status: item_status(&record.status),
        created_at: record.created_at,
        updated_at: record.updated_at,
        closed_at: record.closed_at,
    }
}

fn item_status(value: &str) -> BotItemStatus {
    match value {
        "in_progress" => BotItemStatus::InProgress,
        "needs_you" => BotItemStatus::NeedsYou,
        "waiting" => BotItemStatus::Waiting,
        "done" => BotItemStatus::Done,
        "cancelled" => BotItemStatus::Cancelled,
        _ => BotItemStatus::Planned,
    }
}

fn item_event(record: &ItemEventRecord) -> BotItemEvent {
    BotItemEvent {
        id: record.id.clone(),
        item_id: record.item_id.clone(),
        kind: record.kind.clone(),
        body: record.body.clone(),
        author: record.author.clone(),
        created_at: record.created_at,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

/// A value for a bot request that has no body.
pub fn empty() -> Value {
    json!({})
}
