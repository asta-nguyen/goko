//! The Chat tab: the journal in a centred column (the owner's messages in a
//! filled block, streamed Markdown, collapsed thoughts, one row per tool
//! call), permission cards, and the composer with Send, Stop, and the queued
//! indicator.

use std::collections::HashMap;

use protocol::bot::{BotInfo, BotMessage, MessageKind, MessageRole, TurnStatus};
use rune::{El, ScrollSpec, Tx, col, el, row};
use rune_kit::{Button, ButtonVariant};
use serde_json::Value;

use crate::State;
use crate::bots::state;
use crate::theme::{self, Ink, T11, T11M, T12, T12M, T14M};

/// A tool row shows at most this many lines...
const TOOL_LINES: usize = 20;
/// ...and this many bytes, until Show more.
const TOOL_BYTES: usize = 8 * 1024;
/// The journal and the composer are at most this wide.
pub(super) const CHAT_WIDTH: f32 = 760.0;

/// One row of the journal: a message, a run of thought chunks, or a tool
/// call merged with its updates.
enum Block<'a> {
    Message(&'a BotMessage),
    Thought { id: &'a str, text: String },
    Tool(Tool<'a>),
}

struct Tool<'a> {
    /// The first message's id: the row's key and its expanded state.
    id: &'a str,
    title: Option<&'a str>,
    kind: Option<&'a str>,
    status: Option<&'a str>,
    text: Option<String>,
    /// The latest message's body, shown only when no text can be extracted.
    body: &'a Value,
}

impl<'a> Tool<'a> {
    fn merge(&mut self, message: &'a BotMessage) {
        let field = |name: &str| {
            message
                .body
                .get(name)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        };
        self.title = field("title").or(self.title);
        self.kind = field("kind").or(self.kind);
        self.status = field("status").or(self.status);
        if let Some(text) = tool_text(&message.body) {
            self.text = Some(text);
        }
        self.body = &message.body;
    }
}

fn blocks(messages: &[BotMessage]) -> Vec<Block<'_>> {
    let mut blocks = Vec::new();
    let mut tools: HashMap<&str, usize> = HashMap::new();
    for message in messages {
        match message.kind {
            MessageKind::Thought => {
                let Some(text) = message.body.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(Block::Thought { text: joined, .. }) = blocks.last_mut() {
                    joined.push_str(text);
                } else {
                    blocks.push(Block::Thought {
                        id: &message.id,
                        text: text.to_owned(),
                    });
                }
            }
            MessageKind::ToolCall | MessageKind::ToolResult => {
                let call_id = message.body.get("toolCallId").and_then(Value::as_str);
                let index = match call_id.and_then(|id| tools.get(id)) {
                    Some(&index) => index,
                    None => {
                        blocks.push(Block::Tool(Tool {
                            id: &message.id,
                            title: None,
                            kind: None,
                            status: None,
                            text: None,
                            body: &message.body,
                        }));
                        if let Some(id) = call_id {
                            tools.insert(id, blocks.len() - 1);
                        }
                        blocks.len() - 1
                    }
                };
                if let Block::Tool(tool) = &mut blocks[index] {
                    tool.merge(message);
                }
            }
            _ => blocks.push(Block::Message(message)),
        }
    }
    blocks
}

/// The readable text of a tool message: its string content, the text and
/// diff blocks of an ACP content array, a truncated body, or its raw output
/// or input.
fn tool_text(body: &Value) -> Option<String> {
    let content = match body.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(content_text)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let text = if content.trim().is_empty() {
        ["text", "body"]
            .iter()
            .find_map(|name| body.get(*name).and_then(Value::as_str))
            .map(str::to_owned)
            .or_else(|| {
                ["rawOutput", "rawInput"]
                    .iter()
                    .find_map(|name| match body.get(*name)? {
                        Value::Null => None,
                        Value::String(text) => Some(text.clone()),
                        value => serde_json::to_string_pretty(value).ok(),
                    })
            })
            .unwrap_or_default()
    } else {
        content
    };
    (!text.trim().is_empty()).then_some(text)
}

fn content_text(block: &Value) -> Option<String> {
    match block.get("type")?.as_str()? {
        "content" => block
            .get("content")?
            .get("text")?
            .as_str()
            .map(str::to_owned),
        "diff" => {
            let path = block.get("path")?.as_str()?;
            let new = block
                .get("newText")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(format!("{path}\n{new}"))
        }
        _ => None,
    }
}

pub fn view(s: &State, ink: &Ink) -> El {
    transcript(s, ink, true)
}

pub(super) fn transcript(s: &State, ink: &Ink, compose: bool) -> El {
    let kit = &s.editor.kit;
    let Some(chat) = s.bots.visible_chat() else {
        return col()
            .key("bot-chat")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(8.0)
            .child(theme::working_spinner(14.0, ink, kit))
            .child(theme::txt("Opening chat…", T12, ink.muted));
    };
    let bot = if s.bots.teams.open {
        s.bots
            .teams
            .chat_bot
            .as_deref()
            .and_then(|id| s.bots.entry(id))
    } else {
        s.bots.selected_entry()
    }
    .map(|entry| &entry.bot);
    let name = bot.map_or("the bot", |bot| bot.name.as_str());
    let live = chat.turn.as_ref().is_some_and(|turn| {
        matches!(
            turn.status,
            TurnStatus::Running | TurnStatus::WaitingPermission
        )
    });
    let journal = blocks(&chat.messages);
    let empty = journal.is_empty()
        && chat.streaming.is_none()
        && chat.permissions.is_empty()
        && chat.turn.is_none()
        && !chat.has_more;

    let mut thread = col().w_full().max_w(CHAT_WIDTH).gap(14.0);
    if chat.has_more {
        thread = thread.child(
            row().w_full().justify_center().child(
                Button::new("Load earlier")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| {
                        if s.bots.teams.open {
                            super::team_runs::older_history(s);
                        } else {
                            state::load_history(s);
                        }
                    })
                    .build(kit),
            ),
        );
    }
    for block in &journal {
        let element = match block {
            Block::Message(message) => message_view(s, ink, bot, message),
            Block::Thought { id, text } => Some(thought_row(s, ink, id, text)),
            Block::Tool(tool) => Some(tool_row(s, ink, tool, live)),
        };
        if let Some(element) = element {
            thread = thread.child(element);
        }
    }
    if let Some((id, text)) = &chat.streaming {
        thread = thread.child(reply(
            ink,
            bot,
            id,
            super::copy::reply_markdown(text, true, ink, kit),
            None,
        ));
    } else if live && chat.permissions.is_empty() {
        thread = thread.child(
            row()
                .gap(8.0)
                .items_center()
                .child(theme::working_spinner(12.0, ink, kit))
                .child(theme::txt("Working…", T12, ink.muted)),
        );
    }
    if let Some(turn) = &chat.turn {
        if turn.status == TurnStatus::Interrupted {
            thread = thread.child(banner(
                "This turn was interrupted when the daemon restarted. The partial answer was lost.",
                ink.warning,
            ));
        }
        if turn.status == TurnStatus::Error {
            thread = thread.child(banner(
                turn.message
                    .as_deref()
                    .unwrap_or("The turn ended with an error."),
                ink.danger,
            ));
        }
    }
    for permission in &chat.permissions {
        thread = thread.child(permission_card(s, ink, permission, None, false));
    }

    let messages = col()
        .key("bot-messages")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(20.0)
        .py(16.0)
        .items_center();
    let messages = if empty {
        messages.justify_center().child(greeting(ink, name, bot))
    } else {
        messages
            .scroll(ScrollSpec { stick_bottom: true })
            .child(thread)
    };
    let mut column = col()
        .key("bot-chat")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(messages);
    if let Some(bot_id) = s.bots.selected.as_ref().filter(|_| compose) {
        column = column.child(
            col()
                .w_full()
                .px(20.0)
                .pt(8.0)
                .pb(14.0)
                .items_center()
                .child(composer(s, ink, bot_id, name, chat.queued, live)),
        );
    }
    column
}

fn greeting(ink: &Ink, name: &str, bot: Option<&BotInfo>) -> El {
    let mut greeting = col()
        .key("bot-chat-empty")
        .max_w(420.0)
        .gap(8.0)
        .items_center()
        .child(super::avatar(
            ink,
            bot.map(|bot| bot.id.as_str()),
            name,
            42.0,
        ))
        .child(theme::txt(&format!("Chat with {name}"), T14M, ink.text));
    if let Some(purpose) = bot.map(|bot| bot.purpose.trim()).filter(|p| !p.is_empty()) {
        greeting = greeting.child(theme::txt(purpose, T12, ink.muted).wrap());
    }
    greeting.child(theme::txt(
        "Send a message below to start a turn.",
        T11,
        ink.muted,
    ))
}

fn composer(s: &State, ink: &Ink, bot_id: &str, name: &str, queued: bool, live: bool) -> El {
    let kit = &s.editor.kit;
    let draft = &s.bots.draft_ref(bot_id).text;
    let over = draft.len() > state::TEXT_CAP;
    let edit_bot = bot_id.to_owned();
    let key_bot = bot_id.to_owned();
    let field = rune_kit::TextArea::new(s.bots.draft_ref(bot_id))
        .placeholder(format!("Message {name}"))
        .label("Message")
        .width(None)
        .auto_grow(2, 8)
        .invalid(over)
        .on_edit(move |s: &mut State| s.bots.draft(&edit_bot))
        .on_key(move |s: &mut State, key: &rune::KeyEvent, _tx: &mut Tx| {
            state::composer_key(s, &key_bot, key)
        })
        .build(kit);
    let (hint, color) = if over {
        ("The message is longer than 64 KiB.", ink.danger)
    } else if queued {
        (
            "One message is queued; it runs when the current turn ends.",
            ink.muted,
        )
    } else {
        ("Enter to send · Shift+Enter for a new line", ink.muted)
    };
    let mut actions = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(theme::txt(hint, T11, color).grow(1.0).min_w(0.0).truncate());
    if live {
        actions = actions.child(
            Button::new("Stop")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| state::cancel_turn(s))
                .build(kit),
        );
    }
    actions = actions.child(
        Button::new("Send")
            .variant(ButtonVariant::Submit)
            .disabled(draft.trim().is_empty() || over)
            .on_press(|s: &mut State| state::send_draft(s))
            .build(kit),
    );
    col()
        .key("bot-composer")
        .w_full()
        .max_w(CHAT_WIDTH)
        .gap(6.0)
        .child(field)
        .child(actions)
}

pub(super) fn banner(text: &str, color: rune::Color) -> El {
    theme::txt(text, T12, color)
        .w_full()
        .wrap()
        .padding(8.0)
        .radius(6.0)
        .fill(color.alpha(0.12))
}

fn author(ink: &Ink, id: Option<&str>, name: &str, label: &str) -> El {
    row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(super::avatar(ink, id, name, 22.0))
        .child(theme::txt(label, T11M, ink.text).min_w(0.0).truncate())
}

/// A bot's reply under its author line. A finished reply (`copy` set) gets a
/// Copy button on that line, shown while the pointer is over the reply.
fn reply(ink: &Ink, bot: Option<&BotInfo>, id: &str, content: El, copy: Option<&str>) -> El {
    let name = bot.map_or("Bot", |bot| bot.name.as_str());
    let header = author(ink, bot.map(|bot| bot.id.as_str()), name, name);
    let header = match copy {
        Some(text) => super::copy::header_with_copy(header, text, ink),
        None => header,
    };
    col()
        .key(format!("message:{id}"))
        .w_full()
        .gap(6.0)
        .hover_group_focus()
        .child(header)
        .child(content)
}

fn message_view(s: &State, ink: &Ink, bot: Option<&BotInfo>, message: &BotMessage) -> Option<El> {
    if message.kind == MessageKind::Text
        && let Some(request) = message.body.get("bot_request")
        && let Some((line, failure)) = request_line(request)
    {
        let kind = request
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind == "sent" {
            return Some(
                row()
                    .key(format!("bot-request:{}", message.id))
                    .w_full()
                    .center()
                    .px(12.0)
                    .child(theme::msg_center(&line, T11, ink.muted)),
            );
        }
        let field = |name: &str| {
            request
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let name = if matches!(kind, "request" | "status") {
            field("from")
        } else {
            field("to")
        };
        let id = s
            .bots
            .list
            .iter()
            .find(|entry| entry.bot.name == name)
            .map(|entry| entry.bot.id.as_str());
        let text = body_text(message)?;
        let color = if failure { ink.danger } else { ink.muted };
        return Some(
            col()
                .key(format!("message:{}", message.id))
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .center()
                        .px(12.0)
                        .child(theme::msg_center(&line, T11, color)),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .padding(10.0)
                        .radius(8.0)
                        .border(1.0, ink.border)
                        .child(author(ink, id, name, &format!("{name} (bot)")))
                        .child(theme::txt(&text, T12, ink.text).w_full().wrap()),
                ),
        );
    }
    match message.kind {
        MessageKind::Text if message.role == MessageRole::User => {
            let text = body_text(message)?;
            Some(
                col()
                    .key(format!("message:{}", message.id))
                    .w_full()
                    .gap(4.0)
                    .padding(10.0)
                    .radius(8.0)
                    .fill(ink.text.alpha(0.06))
                    .child(theme::txt("You", T11M, ink.muted))
                    .child(super::links::plain_text(&text, ink.text, ink.accent)),
            )
        }
        MessageKind::Text if message.role == MessageRole::Assistant => {
            let text = body_text(message)?;
            Some(reply(
                ink,
                bot,
                &message.id,
                super::copy::reply_markdown(&text, false, ink, &s.editor.kit),
                Some(&text),
            ))
        }
        MessageKind::Error => {
            let text = body_text(message)?;
            Some(banner(&text, ink.danger).key(format!("message:{}", message.id)))
        }
        _ => None,
    }
}

fn body_text(message: &BotMessage) -> Option<String> {
    message
        .body
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn request_line(marker: &Value) -> Option<(String, bool)> {
    let field = |name: &str| marker.get(name).and_then(Value::as_str);
    let kind = field("kind")?;
    let from = field("from")?;
    let to = field("to")?;
    let purpose = field("purpose")?;
    match kind {
        "sent" | "request" if purpose == "status" => {
            Some((format!("{from} told {to} (status)"), false))
        }
        "sent" | "request" => Some((format!("{from} asked {to} ({purpose})"), false)),
        "status" => Some((format!("{from} told {to} (status)"), false)),
        "answer" if purpose == "handoff" => {
            Some((format!("{to} reported back to {from} (handoff)"), false))
        }
        "answer" => Some((format!("{to} answered {from} ({purpose})"), false)),
        "error" => Some((format!("{to} could not answer {from} ({purpose})"), true)),
        _ => None,
    }
}

/// A clickable one-line header that opens or closes the row `id`.
fn row_header(ink: &Ink, id: &str, label: &str, open: bool) -> El {
    let id = id.to_owned();
    row()
        .w_full()
        .h(28.0)
        .px(6.0)
        .gap(8.0)
        .items_center()
        .radius(6.0)
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .on_press(move |s: &mut State| s.bots.toggle_expanded(&id))
}

/// The detail under an open row, indented past its glyph.
fn row_detail(ink: &Ink, body: El) -> El {
    row().w_full().child(el().w(20.0)).child(
        body.grow(1.0)
            .min_w(0.0)
            .padding(8.0)
            .radius(6.0)
            .border(1.0, ink.border)
            .fill(ink.panel),
    )
}

fn chevron(open: bool, ink: &Ink) -> El {
    theme::ic(
        if open {
            &theme::CHEVRON_DOWN
        } else {
            &theme::CHEVRON_RIGHT
        },
        14.0,
        ink.muted,
    )
}

fn is_open(s: &State, id: &str) -> bool {
    s.bots
        .visible_chat()
        .is_some_and(|chat| chat.expanded.contains(id))
}

fn thought_row(s: &State, ink: &Ink, id: &str, text: &str) -> El {
    let open = is_open(s, id);
    let preview = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut header = row_header(ink, id, "Thinking", open)
        .child(chevron(open, ink))
        .child(theme::txt("Thinking", T12M, ink.muted));
    if !open {
        header = header.child(
            theme::txt(preview.trim(), T12, ink.muted.alpha(0.7))
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    }
    let mut block = col()
        .key(format!("thought:{id}"))
        .w_full()
        .gap(4.0)
        .child(header);
    if open {
        block = block.child(row_detail(
            ink,
            col().child(theme::txt(text, T12, ink.muted).w_full().wrap()),
        ));
    }
    block
}

fn tool_row(s: &State, ink: &Ink, tool: &Tool, live: bool) -> El {
    let kit = &s.editor.kit;
    let open = is_open(s, tool.id);
    let title = tool.title.unwrap_or("Tool call");
    let glyph = match tool.status {
        Some("pending" | "in_progress") if live => theme::working_spinner(12.0, ink, kit),
        Some("completed") => theme::ic(&theme::CHECK, 12.0, ink.success),
        Some("failed") => theme::ic(&theme::X, 12.0, ink.danger),
        _ => el().size(6.0, 6.0).radius(3.0).fill(ink.muted),
    };
    let mut header = row_header(ink, tool.id, title, open)
        .child(el().size(14.0, 14.0).center().child(glyph))
        .child(
            theme::txt(title, T12, ink.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(kind) = tool.kind {
        header = header.child(theme::txt(kind, T11, ink.muted));
    }
    header = header.child(chevron(open, ink));
    let mut block = col()
        .key(format!("tool:{}", tool.id))
        .w_full()
        .gap(4.0)
        .child(header);
    if open {
        let source = tool
            .text
            .clone()
            .unwrap_or_else(|| serde_json::to_string_pretty(tool.body).unwrap_or_default());
        let full = s
            .bots
            .visible_chat()
            .is_some_and(|chat| chat.full.contains(tool.id));
        let over = source.lines().count() > TOOL_LINES || source.len() > TOOL_BYTES;
        let shown = if full || !over {
            source
        } else {
            truncate_tool(&source)
        };
        let mut detail = col()
            .gap(6.0)
            .child(theme::txt(&shown, T11, ink.muted).w_full().wrap_anywhere());
        if over {
            let id = tool.id.to_owned();
            detail = detail.child(
                Button::new(if full { "Show less" } else { "Show more" })
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| s.bots.toggle_full(&id))
                    .build(kit),
            );
        }
        block = block.child(row_detail(ink, detail));
    }
    block
}

fn truncate_tool(text: &str) -> String {
    let mut shown = String::new();
    for (index, line) in text.lines().enumerate() {
        if index >= TOOL_LINES || shown.len() + line.len() > TOOL_BYTES {
            break;
        }
        if !shown.is_empty() {
            shown.push('\n');
        }
        shown.push_str(line);
    }
    shown.push_str("\n…");
    shown
}

pub(super) fn permission_card(
    s: &State,
    ink: &Ink,
    request: &protocol::bot::BotPermission,
    bot_id: Option<&str>,
    allow_for_worker: bool,
) -> El {
    let kit = &s.editor.kit;
    let title = request
        .tool_call
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| {
            request
                .tool_call
                .pointer("/_meta/cognition.ai~1editableCommand")
                .and_then(Value::as_str)
        })
        .unwrap_or("Permission needed");
    let mut card = col()
        .key(format!("permission:{}", request.request_id))
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .border(1.0, ink.warning)
        .fill(ink.warning.alpha(0.08))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(theme::ic(&theme::TRIANGLE_ALERT, 14.0, ink.warning))
                .child(
                    theme::txt(title, T12M, ink.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        )
        .child(theme::txt(
            "The bot asks for permission. The first answer wins.",
            T11,
            ink.muted,
        ));
    let primary = request
        .options
        .iter()
        .position(|option| option.kind.starts_with("allow"));
    let mut actions = row().gap(6.0).flex_wrap();
    for (index, option) in request.options.iter().enumerate() {
        let variant = if Some(index) == primary {
            ButtonVariant::Submit
        } else if option.kind.starts_with("reject") {
            ButtonVariant::Outline
        } else {
            ButtonVariant::Neutral
        };
        let request_id = request.request_id.clone();
        let option_id = option.option_id.clone();
        let answer_bot = bot_id.map(str::to_owned);
        let chat_id = request.chat_id.clone();
        actions = actions.child(
            Button::new(&option.name)
                .variant(variant)
                .on_press(move |s: &mut State| match &answer_bot {
                    Some(bot_id) => state::answer_permission_for(
                        s,
                        bot_id,
                        &chat_id,
                        &request_id,
                        Some(&option_id),
                    ),
                    None => state::answer_permission(s, &request_id, Some(&option_id)),
                })
                .build(kit),
        );
    }
    if allow_for_worker
        && let (Some(bot_id), Some(allow)) = (
            bot_id,
            request
                .options
                .iter()
                .find(|option| option.kind.starts_with("allow")),
        )
    {
        let bot_id = bot_id.to_owned();
        let chat_id = request.chat_id.clone();
        let request_id = request.request_id.clone();
        let option_id = allow.option_id.clone();
        actions = actions.child(
            Button::new("Allow for this worker")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut State| {
                    state::answer_permission_for_worker(
                        s,
                        &bot_id,
                        &chat_id,
                        &request_id,
                        Some(&option_id),
                    );
                })
                .build(kit),
        );
    }
    if !request
        .options
        .iter()
        .any(|option| option.kind.starts_with("reject"))
    {
        let request_id = request.request_id.clone();
        let answer_bot = bot_id.map(str::to_owned);
        let chat_id = request.chat_id.clone();
        actions = actions.child(
            Button::new("Deny")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut State| match &answer_bot {
                    Some(bot_id) => {
                        state::answer_permission_for(s, bot_id, &chat_id, &request_id, None)
                    }
                    None => state::answer_permission(s, &request_id, None),
                })
                .build(kit),
        );
    }
    card = card.child(actions);
    if request.options.is_empty() {
        card = card.child(theme::txt(
            "The agent offered no options; the turn continues or ends as it decides.",
            T11,
            ink.muted,
        ));
    }
    card
}
