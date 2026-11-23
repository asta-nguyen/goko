//! The Bots view: bot list, Home items, and the Home chat.

use crate::daemon::Daemon;
use crate::theme::{self, Ink, T11ST, T12, T14M};
use app_core::error::BridgeError;
use protocol::bot::{BotChat, BotInfo, BotItem, BotListEntry, BotMessage, BotPermission};
use protocol::message::{Event, Request};
use rune::{El, Tx, col, row};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tab {
    #[default]
    Home,
    Chat,
}

pub struct BotsState {
    pub entries: Vec<BotListEntry>,
    pub selected: Option<String>,
    pub chat: Option<BotChat>,
    pub items: Vec<BotItem>,
    pub permission: Option<BotPermission>,
    pub composer: rune::edit::TextEdit,
    pub tab: Tab,
    pub notice: Option<String>,
    pub enabled: bool,
    pending: Vec<Pending>,
}

struct Pending {
    kind: PendingKind,
    rx: Receiver<Result<Value, BridgeError>>,
}

#[derive(Clone, Copy)]
enum PendingKind {
    List,
    Create,
    Chat,
    Items,
    Send,
    Answer,
}

impl Default for BotsState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            selected: None,
            chat: None,
            items: Vec::new(),
            permission: None,
            composer: rune::edit::TextEdit::new(""),
            tab: Tab::Home,
            notice: None,
            enabled: false,
            pending: Vec::new(),
        }
    }
}

impl BotsState {
    pub fn on_connected(&mut self, daemon: &Daemon) {
        self.enabled = daemon.supports_bots();
        if self.enabled {
            self.load(daemon);
        }
    }

    pub fn on_disconnected(&mut self) {
        self.notice = Some("the daemon is not reachable".into());
    }

    fn push(&mut self, kind: PendingKind, rx: Option<Receiver<Result<Value, BridgeError>>>) {
        if let Some(rx) = rx {
            self.pending.push(Pending { kind, rx });
        }
    }

    fn load(&mut self, daemon: &Daemon) {
        self.push(
            PendingKind::List,
            daemon.call_json(|id| Request::BotList { id }),
        );
    }

    pub fn select(&mut self, daemon: &Daemon, bot_id: &str) {
        self.selected = Some(bot_id.to_owned());
        let chat_id = self
            .entries
            .iter()
            .find(|entry| entry.bot.id == bot_id)
            .map(|entry| entry.bot.chat_id.clone());
        let Some(chat_id) = chat_id else { return };
        let bot = bot_id.to_owned();
        self.push(
            PendingKind::Chat,
            daemon.call_json(move |id| Request::BotChatOpen { id, bot_id: bot }),
        );
        let bot = bot_id.to_owned();
        self.push(
            PendingKind::Items,
            daemon.call_json(move |id| Request::BotItemList {
                id,
                bot_id: bot,
                include_closed: Some(true),
            }),
        );
        let _ = chat_id;
    }

    pub fn create(&mut self, daemon: &Daemon, agents: &[app_core::acp::AcpAgent]) {
        let Some(agent) = agents.iter().find(|agent| agent.available) else {
            self.notice = Some("No ACP agent is available in Settings".into());
            return;
        };
        let name = format!("Bot {}", self.entries.len() + 1);
        let agent = protocol::bot::BotAgent {
            id: agent.id.clone(),
            label: agent.label.clone(),
            command: agent.command.clone(),
        };
        self.push(
            PendingKind::Create,
            daemon.call_json(move |id| Request::BotCreate {
                id,
                name,
                purpose: String::new(),
                agent,
                extra_args: Vec::new(),
                permission_mode: protocol::bot::BotPermissionMode::Ask,
            }),
        );
    }

    pub fn send_chat(&mut self, daemon: &Daemon) {
        let Some(bot_id) = self.selected.clone() else {
            return;
        };
        let Some(chat_id) = self.chat.as_ref().map(|chat| chat.chat.id.clone()) else {
            return;
        };
        let text = self.composer.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.composer = rune::edit::TextEdit::new("");
        self.push(
            PendingKind::Send,
            daemon.call_json(move |id| Request::BotChatSend {
                id,
                bot_id,
                chat_id,
                text,
            }),
        );
    }

    pub fn answer_permission(&mut self, daemon: &Daemon, option_id: Option<String>) {
        let Some(permission) = self.permission.take() else {
            return;
        };
        let Some(bot_id) = self.selected.clone() else {
            return;
        };
        let chat_id = permission.chat_id.clone();
        self.push(
            PendingKind::Answer,
            daemon.call_json(move |id| Request::BotPermissionAnswer {
                id,
                bot_id,
                chat_id,
                request_id: permission.request_id,
                option_id,
            }),
        );
    }

    pub fn poll(&mut self, daemon: &Daemon) -> bool {
        let pending = std::mem::take(&mut self.pending);
        let mut keep = Vec::new();
        let mut changed = false;
        for pending in pending {
            match pending.rx.try_recv() {
                Ok(Ok(value)) => {
                    self.apply_result(pending.kind, value, daemon);
                    changed = true;
                }
                Ok(Err(error)) => {
                    self.notice = Some(error.message);
                    changed = true;
                }
                Err(TryRecvError::Empty) => keep.push(pending),
                Err(TryRecvError::Disconnected) => {}
            }
        }
        self.pending = keep;
        changed
    }

    fn apply_result(&mut self, kind: PendingKind, value: Value, daemon: &Daemon) {
        match kind {
            PendingKind::List => {
                let entries: Vec<BotListEntry> =
                    serde_json::from_value(value["bots"].clone()).unwrap_or_default();
                self.entries = entries;
                if self.selected.is_none()
                    && let Some(first) = self.entries.first().map(|entry| entry.bot.id.clone())
                {
                    self.select(daemon, &first);
                }
            }
            PendingKind::Create => {
                if let Ok(bot) = serde_json::from_value::<BotInfo>(value) {
                    self.select(daemon, &bot.id);
                    self.load(daemon);
                }
            }
            PendingKind::Chat => {
                self.chat = serde_json::from_value::<BotChat>(value).ok();
            }
            PendingKind::Items => {
                self.items = serde_json::from_value(value["items"].clone()).unwrap_or_default();
            }
            PendingKind::Send | PendingKind::Answer => {}
        }
    }

    #[allow(clippy::collapsible_match)]
    pub fn apply_event(&mut self, event: Event) {
        match event {
            Event::BotUpdated { bot } => {
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.bot.id == bot.id) {
                    entry.bot = bot;
                }
            }
            Event::BotChatMessage { chat_id, message } => {
                if let Some(chat) = &mut self.chat
                    && chat.chat.id == chat_id
                {
                    chat.messages.push(message);
                }
            }
            Event::BotChatDelta {
                chat_id,
                message_id,
                text,
            } => {
                if let Some(chat) = &mut self.chat
                    && chat.chat.id == chat_id
                {
                    if let Some(message) = chat.messages.iter_mut().find(|m| m.id == message_id) {
                        if let Some(body) = message.body.get_mut("text") {
                            let current = body.as_str().unwrap_or_default().to_owned();
                            *body = json!(format!("{current}{text}"));
                        }
                    } else {
                        chat.messages.push(BotMessage {
                            id: message_id,
                            seq: 0,
                            role: "assistant".into(),
                            kind: "text".into(),
                            body: json!({ "text": text }),
                            created_at: 0,
                        });
                    }
                }
            }
            Event::BotChatTurn { chat_id, turn } => {
                if let Some(chat) = &mut self.chat
                    && chat.chat.id == chat_id
                {
                    chat.turn = Some(turn);
                }
            }
            Event::BotPermissionRequest { chat_id, request } => {
                if self
                    .chat
                    .as_ref()
                    .is_some_and(|chat| chat.chat.id == chat_id)
                {
                    self.permission = Some(request);
                }
            }
            Event::BotPermissionClosed { request_id, .. } => {
                if self
                    .permission
                    .as_ref()
                    .is_some_and(|permission| permission.request_id == request_id)
                {
                    self.permission = None;
                }
            }
            Event::BotItemUpdated { item } => {
                if let Some(existing) = self
                    .items
                    .iter_mut()
                    .find(|entry| entry.number == item.number)
                {
                    *existing = item;
                } else {
                    self.items.push(item);
                }
            }
            _ => {}
        }
    }
}

pub fn workspace(s: &crate::State, ink: &Ink) -> El {
    let bots = &s.bots;
    if !bots.enabled {
        return message(
            "Bots need gokod 0.2.0 or newer; restart Goko after updating.",
            ink,
        );
    }
    let mut root = row().w_full().h_full().min_h(0.0);
    let mut list = col()
        .w(260.0)
        .h_full()
        .border_sides([0.0, 1.0, 0.0, 0.0], ink.border)
        .padding(8.0)
        .gap(4.0);
    list = list.child(theme::txt("Bots", T11ST, ink.muted));
    list = list.child(
        row()
            .h(28.0)
            .px(8.0)
            .items_center()
            .radius(6.0)
            .border(1.0, ink.border)
            .on_press_tx(|st: &mut crate::State, _tx: &mut Tx| {
                st.bots.create(&st.daemon, &st.editor.acp_agents);
            })
            .child(theme::txt("+ New bot", T12, ink.text)),
    );
    for entry in &bots.entries {
        let id = entry.bot.id.clone();
        let selected = bots.selected.as_deref() == Some(id.as_str());
        let label = format!("{}  ·  {}", entry.bot.name, entry.bot.agent_label);
        let mut item = row()
            .h(30.0)
            .px(6.0)
            .items_center()
            .radius(6.0)
            .fill(ink.bg)
            .border(if selected { 1.0 } else { 0.0 }, ink.border)
            .on_press_tx(move |st: &mut crate::State, _tx: &mut Tx| {
                st.bots.select(&st.daemon, &id);
            });
        if entry.needs_you > 0 {
            item = item.child(theme::txt("●", T12, ink.accent));
        }
        list = list.child(item.child(theme::txt(
            &label,
            T12,
            if selected { ink.text } else { ink.muted },
        )));
    }
    root = root.child(list);

    let mut main = col().grow(1.0).min_w(0.0).h_full().min_h(0.0);
    let Some(selected) = bots
        .entries
        .iter()
        .find(|entry| Some(entry.bot.id.as_str()) == bots.selected.as_deref())
    else {
        return root.child(message("Select a bot", ink));
    };
    let mut header = row()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border);
    header = header.child(theme::txt(&selected.bot.name, T14M, ink.text));
    header = header.child(tab(
        "Home",
        bots.tab == Tab::Home,
        ink,
        |st: &mut crate::State, _| {
            st.bots.tab = Tab::Home;
        },
    ));
    header = header.child(tab(
        "Chat",
        bots.tab == Tab::Chat,
        ink,
        |st: &mut crate::State, _| {
            st.bots.tab = Tab::Chat;
        },
    ));
    if let Some(turn) = &selected.turn {
        header = header.child(theme::txt(turn.status.as_str(), T12, ink.muted));
    }
    main = main.child(header);
    main = main.child(if bots.tab == Tab::Home {
        home(s, ink)
    } else {
        chat(s, ink)
    });
    root.child(main)
}

fn home(s: &crate::State, ink: &Ink) -> El {
    let bots = &s.bots;
    let mut body = col().grow(1.0).min_h(0.0).padding(12.0).gap(6.0);
    if bots.items.is_empty() {
        return body.child(theme::txt("No items yet.", T12, ink.muted));
    }
    for item in &bots.items {
        body = body.child(
            row()
                .h(28.0)
                .items_center()
                .gap(8.0)
                .child(theme::txt(&format!("{}", item.number), T12, ink.muted))
                .child(theme::txt(item.status.as_str(), T12, ink.accent))
                .child(theme::txt(&item.title, T12, ink.text)),
        );
    }
    body
}

fn chat(s: &crate::State, ink: &Ink) -> El {
    let bots = &s.bots;
    let mut body = col().grow(1.0).min_h(0.0).padding(12.0).gap(6.0);
    if let Some(chat) = &bots.chat {
        for message in chat.messages.iter().rev().take(40).rev() {
            let text = match message.kind.as_str() {
                "text" => message.body["text"].as_str().unwrap_or_default().to_owned(),
                "tool_call" => format!(
                    "[tool] {}",
                    message.body["update"]["title"]
                        .as_str()
                        .unwrap_or("tool call")
                ),
                "permission" => format!(
                    "[permission] {}",
                    message.body["tool_call"]["title"]
                        .as_str()
                        .unwrap_or("request")
                ),
                "context" | "turn" => continue,
                _ => continue,
            };
            if text.is_empty() {
                continue;
            }
            body = body.child(theme::txt(
                &format!(
                    "{}: {text}",
                    if message.role == "user" { "you" } else { "bot" }
                ),
                T12,
                if message.role == "user" {
                    ink.muted
                } else {
                    ink.text
                },
            ));
        }
    }
    if let Some(permission) = &bots.permission {
        let title = permission.tool_call["title"]
            .as_str()
            .unwrap_or("permission");
        let mut card = row().h(32.0).items_center().gap(6.0);
        card = card.child(theme::txt(&format!("Permission: {title}"), T12, ink.text));
        for option in &permission.options {
            let id = option.option_id.clone();
            card = card.child(
                row()
                    .h(24.0)
                    .px(8.0)
                    .items_center()
                    .radius(4.0)
                    .border(1.0, ink.border)
                    .on_press_tx(move |st: &mut crate::State, _tx: &mut Tx| {
                        st.bots.answer_permission(&st.daemon, Some(id.clone()));
                    })
                    .child(theme::txt(&option.name, T12, ink.text)),
            );
        }
        body = body.child(card);
    }
    body = body.child(
        rune_kit::TextInput::new(&s.bots.composer)
            .placeholder("Message")
            .on_edit(|st: &mut crate::State| -> &mut rune::edit::TextEdit { &mut st.bots.composer })
            .on_submit(|st: &mut crate::State, _tx: &mut Tx| {
                st.bots.send_chat(&st.daemon);
            })
            .build(&s.editor.kit)
            .w_full(),
    );
    body
}

fn tab(
    label: &str,
    active: bool,
    ink: &Ink,
    action: impl Fn(&mut crate::State, &mut Tx) + 'static,
) -> El {
    row()
        .h(26.0)
        .px(8.0)
        .items_center()
        .radius(5.0)
        .fill(ink.bg)
        .border(1.0, ink.border)
        .on_press_tx(move |st: &mut crate::State, tx: &mut Tx| {
            action(st, tx);
        })
        .child(theme::txt(
            label,
            T12,
            if active { ink.text } else { ink.muted },
        ))
}

fn message(text: &str, ink: &Ink) -> El {
    row()
        .grow(1.0)
        .w_full()
        .h_full()
        .items_center()
        .padding(24.0)
        .child(theme::txt(text, T12, ink.muted))
}
