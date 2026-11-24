//! The Chat tab: the journal, streamed text, tool cards, permission cards,
//! the composer, Stop, and the queued indicator.

use protocol::bot::{BotMessage, MessageKind, MessageRole, TurnStatus};
use rune::{El, ScrollSpec, Tx, col, row};

use crate::State;
use crate::bots::state;
use crate::theme::{self, Ink, T11, T11M, T12, T12M};

/// A tool card shows at most this many lines...
const TOOL_LINES: usize = 20;
/// ...and this many bytes, until Show more.
const TOOL_BYTES: usize = 8 * 1024;

pub fn view(s: &State, ink: &Ink) -> El {
    let Some(chat) = &s.bots.chat else {
        return col()
            .key("bot-chat")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(theme::txt(
                "Open the chat to talk to this bot.",
                T12,
                ink.muted,
            ));
    };
    let mut column = col()
        .key("bot-chat")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0);
    if chat.has_more {
        column = column.child(
            crate::bots::small_button("Load earlier", ink)
                .on_press(|s: &mut State| state::load_history(s)),
        );
    }
    let mut messages = col()
        .key("bot-messages")
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: true });
    for message in &chat.messages {
        if let Some(element) = message_view(s, ink, message) {
            messages = messages.child(element);
        }
    }
    if let Some((_, text)) = &chat.streaming {
        messages = messages.child(
            rune_kit::Markdown::new(text)
                .streaming(true)
                .build(&s.editor.kit),
        );
    }
    if let Some(turn) = &chat.turn {
        if turn.status == TurnStatus::Interrupted {
            messages = messages.child(banner(
                "This turn was interrupted when the daemon restarted. The partial answer was lost.",
                ink.warning,
            ));
        }
        if turn.status == TurnStatus::Error {
            messages = messages.child(banner(
                turn.message
                    .as_deref()
                    .unwrap_or("The turn ended with an error."),
                ink.danger,
            ));
        }
    }
    for permission in &chat.permissions {
        messages = messages.child(permission_card(ink, permission));
    }
    column = column.child(messages);

    if chat.queued {
        column = column.child(theme::txt(
            "One message is queued; it runs when the current turn ends.",
            T11,
            ink.muted,
        ));
    }
    let Some(bot_id) = s.bots.selected.clone() else {
        return column;
    };
    let draft = &s.bots.draft_ref(&bot_id).text;
    if draft.len() > state::TEXT_CAP {
        column = column.child(theme::txt(
            "The message is longer than 64 KiB.",
            T11,
            ink.danger,
        ));
    }
    let edit = s.bots.draft_ref(&bot_id);
    let key_bot = bot_id.clone();
    let field = rune_kit::TextInput::new(edit)
        .placeholder("Message the bot")
        .height(60.0)
        .width(Some(520.0))
        .on_edit(move |s: &mut State| s.bots.draft(&key_bot))
        .on_key({
            let key_bot = bot_id.clone();
            move |s: &mut State, key: &rune::KeyEvent, _tx: &mut Tx| {
                state::composer_key(s, &key_bot, key)
            }
        })
        .build(&s.editor.kit);
    let running = chat.turn.as_ref().is_some_and(|turn| {
        matches!(
            turn.status,
            TurnStatus::Running | TurnStatus::WaitingPermission
        )
    });
    let mut composer = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(field.grow(1.0).min_w(0.0));
    composer = composer.child(
        crate::bots::small_button("Send", ink).on_press(|s: &mut State| state::send_draft(s)),
    );
    if running {
        composer = composer.child(
            crate::bots::small_button("Stop", ink).on_press(|s: &mut State| state::cancel_turn(s)),
        );
    }
    column.child(composer)
}

fn banner(text: &str, color: rune::Color) -> El {
    theme::txt(text, T12, color)
        .w_full()
        .padding(8.0)
        .radius(6.0)
        .fill(color.alpha(0.12))
}

fn message_view(s: &State, ink: &Ink, message: &BotMessage) -> Option<El> {
    if message.kind == MessageKind::Text
        && let Some(request) = message.body.get("bot_request")
        && let Some((line, failure)) = request_line(request)
    {
        let kind = request
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if kind == "sent" {
            return Some(
                row()
                    .key(format!("bot-request:{}", message.id))
                    .w_full()
                    .center()
                    .child(theme::txt(&line, T11, ink.muted)),
            );
        }
        let field = |name: &str| {
            request
                .get(name)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        let name = if matches!(kind, "request" | "status") {
            field("from")
        } else {
            field("to")
        };
        let text = body_text(message)?;
        let color = if failure { ink.danger } else { ink.muted };
        return Some(
            col()
                .key(format!("message:{}", message.id))
                .w_full()
                .gap(2.0)
                .child(row().w_full().center().child(theme::txt(&line, T11, color)))
                .child(theme::txt(&format!("{name} (bot)"), T11M, ink.muted))
                .child(theme::txt(&text, T12, ink.text)),
        );
    }
    match message.kind {
        MessageKind::Text if message.role == MessageRole::User => {
            let text = body_text(message)?;
            Some(
                col()
                    .key(format!("message:{}", message.id))
                    .w_full()
                    .gap(2.0)
                    .child(theme::txt("You", T11M, ink.muted))
                    .child(theme::txt(&text, T12, ink.text)),
            )
        }
        MessageKind::Text if message.role == MessageRole::Assistant => {
            let text = body_text(message)?;
            Some(
                rune_kit::Markdown::new(text)
                    .build(&s.editor.kit)
                    .key(format!("message:{}", message.id)),
            )
        }
        MessageKind::Thought => {
            let text = body_text(message)?;
            Some(theme::txt(&text, T12, ink.muted))
        }
        MessageKind::ToolCall | MessageKind::ToolResult => Some(tool_card(s, ink, message)),
        MessageKind::Error => {
            let text = body_text(message)?;
            Some(theme::txt(&text, T12, ink.danger))
        }
        _ => None,
    }
}

fn body_text(message: &BotMessage) -> Option<String> {
    message
        .body
        .get("text")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn request_line(marker: &serde_json::Value) -> Option<(String, bool)> {
    let field = |name: &str| marker.get(name).and_then(serde_json::Value::as_str);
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

fn tool_card(s: &State, ink: &Ink, message: &BotMessage) -> El {
    let title = message
        .body
        .get("title")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            message
                .body
                .get("toolCallId")
                .and_then(serde_json::Value::as_str)
        })
        .unwrap_or(if message.kind == MessageKind::ToolResult {
            "Tool result"
        } else {
            "Tool call"
        });
    let full = serde_json::to_string_pretty(&message.body).unwrap_or_default();
    let source = message
        .body
        .get("content")
        .and_then(serde_json::Value::as_str)
        .or_else(|| message.body.get("text").and_then(serde_json::Value::as_str))
        .unwrap_or(&full);
    let expanded = s
        .bots
        .chat
        .as_ref()
        .is_some_and(|chat| chat.expanded.contains(&message.id));
    let over = source.lines().count() > TOOL_LINES || source.len() > TOOL_BYTES;
    let shown = if expanded || !over {
        source.to_owned()
    } else {
        truncate_tool(source)
    };
    let mut card = col()
        .key(format!("tool:{}", message.id))
        .w_full()
        .gap(4.0)
        .padding(8.0)
        .radius(6.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(theme::txt(title, T12M, ink.text))
        .child(theme::txt(&shown, T11, ink.muted));
    if over {
        let message_id = message.id.clone();
        card = card.child(
            crate::bots::small_button(if expanded { "Show less" } else { "Show more" }, ink)
                .on_press(move |s: &mut State| s.bots.toggle_expanded(&message_id)),
        );
    }
    card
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

fn permission_card(ink: &Ink, request: &protocol::bot::BotPermission) -> El {
    let title = request
        .tool_call
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Permission needed");
    let mut card = col()
        .key(format!("permission:{}", request.request_id))
        .w_full()
        .gap(6.0)
        .padding(10.0)
        .radius(6.0)
        .border(1.0, ink.warning)
        .fill(ink.warning.alpha(0.08))
        .child(theme::txt(title, T12M, ink.text))
        .child(theme::txt(
            "The bot asks for permission. The first answer wins.",
            T11,
            ink.muted,
        ));
    let mut actions = row().gap(6.0);
    for option in &request.options {
        let request_id = request.request_id.clone();
        let option_id = option.option_id.clone();
        actions = actions.child(crate::bots::small_button(&option.name, ink).on_press(
            move |s: &mut State| {
                state::answer_permission(s, &request_id, Some(&option_id));
            },
        ));
    }
    if !request
        .options
        .iter()
        .any(|option| option.kind.starts_with("reject"))
    {
        let request_id = request.request_id.clone();
        actions = actions.child(crate::bots::small_button("Deny", ink).on_press(
            move |s: &mut State| {
                state::answer_permission(s, &request_id, None);
            },
        ));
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
