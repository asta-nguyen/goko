//! The Bots view: the bot list, Home (items), and Chat, plus the create,
//! edit, and delete dialogs.

pub mod chat;
pub mod create;
pub mod home;
pub mod list;
pub mod state;

pub use state::BotsState;

use protocol::bot::{BotListEntry, TurnStatus};
use rune::{Color, El, col, el, row};

use crate::State;
use crate::theme::{self, Ink, T12, T12M, T14M};

pub fn workspace(s: &State, ink: &Ink) -> El {
    if !s.daemon.supports_bots() {
        return col()
            .key("bots-disabled")
            .grow(1.0)
            .h_full()
            .min_h(0.0)
            .center()
            .gap(6.0)
            .child(theme::txt("Bots need a newer daemon", T14M, ink.text))
            .child(theme::txt(
                "Bots need gokod 0.2.0 or newer. Update Goko, then restart the app. Goko never \
                 restarts a daemon that may own sessions.",
                T12,
                ink.muted,
            ));
    }
    if s.bots.dialog.is_some() {
        return create::view(s, ink);
    }
    row()
        .key("bots-workspace")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(list::panel(s, ink))
        .child(el().w(1.0).h_full().fill(ink.border))
        .child(main_panel(s, ink))
}

fn main_panel(s: &State, ink: &Ink) -> El {
    let mut column = col()
        .key("bots-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(14.0)
        .gap(12.0);
    let Some(entry) = s.bots.selected_entry() else {
        return column
            .center()
            .child(theme::txt("No bot yet", T14M, ink.text))
            .child(theme::txt(
                "Create a bot to give it a home, a purpose, and a chat.",
                T12,
                ink.muted,
            ));
    };
    column = column.child(header(s, ink, entry));
    column = column.child(match s.bots.tab {
        state::BotTab::Home => home::view(s, ink),
        state::BotTab::Chat => chat::view(s, ink),
    });
    column
}

fn header(s: &State, ink: &Ink, entry: &BotListEntry) -> El {
    let edit_id = entry.bot.id.clone();
    let delete_id = entry.bot.id.clone();
    let bot = entry.bot.clone();
    row()
        .key("bots-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(theme::txt(&entry.bot.name, T14M, ink.text))
                .child(theme::txt(&entry.bot.agent_label, T12, ink.muted))
                .child(status_chip(entry, ink)),
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(tab_button("Home", s.bots.tab == state::BotTab::Home, ink))
                .child(tab_button("Chat", s.bots.tab == state::BotTab::Chat, ink))
                .child(small_button("Edit", ink).on_press(move |s: &mut State| {
                    let form = state::BotForm::from_bot(&bot);
                    s.bots.dialog = Some(state::Dialog::Edit {
                        bot_id: edit_id.clone(),
                        form,
                    });
                    s.bots.dialog_error = None;
                }))
                .child(small_button("Delete", ink).on_press(move |s: &mut State| {
                    s.bots.dialog = Some(state::Dialog::Delete {
                        bot_id: delete_id.clone(),
                        delete_home: false,
                    });
                    s.bots.dialog_error = None;
                })),
        )
}

pub fn tab_button(label: &str, active: bool, ink: &Ink) -> El {
    let mut button = theme::btn_sm(label, None, !active, ink);
    if active {
        button = button.fill(ink.text.alpha(0.10));
    }
    let tab = if label == "Chat" {
        state::BotTab::Chat
    } else {
        state::BotTab::Home
    };
    button.on_press(move |s: &mut State| {
        s.bots.tab = tab;
        if tab == state::BotTab::Chat
            && let Some(bot_id) = s.bots.selected.clone()
            && s.bots.chat.is_none()
        {
            state::request_open_chat(s, &bot_id);
        }
    })
}

pub fn small_button(label: &str, ink: &Ink) -> El {
    theme::btn_sm(label, None, true, ink)
}

fn status_chip(entry: &BotListEntry, ink: &Ink) -> El {
    let (text, color) = status(entry, ink);
    theme::txt(text, T12M, color)
        .px(6.0)
        .py(2.0)
        .radius(6.0)
        .fill(color.alpha(0.12))
}

fn status(entry: &BotListEntry, ink: &Ink) -> (&'static str, Color) {
    let Some(turn) = &entry.turn else {
        return ("idle", ink.muted);
    };
    match turn.status {
        TurnStatus::Running => ("running", ink.accent),
        TurnStatus::WaitingPermission => ("waiting for you", ink.warning),
        TurnStatus::Error => ("error", ink.danger),
        _ => ("idle", ink.muted),
    }
}

pub fn status_dot(entry: &BotListEntry, ink: &Ink) -> El {
    let (_, color) = status(entry, ink);
    el().size(8.0, 8.0).radius(4.0).fill(color)
}
