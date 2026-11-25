//! The Bots view's left column: every bot with its avatar, agent, status dot, and
//! Needs-you badge.

use rune::{El, ScrollSpec, col, row};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::State;
use crate::bots::{state, team_runs};
use crate::theme::{self, Ink, T11, T11M_LH, T12, T12M, T14M};

pub fn panel(s: &State, ink: &Ink) -> El {
    let mut column = col()
        .key("bots-list")
        .w(232.0)
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(4.0);
    column = column.child(
        row()
            .w_full()
            .h(30.0)
            .items_center()
            .justify_between()
            .padding(4.0)
            .child(theme::txt("Bots", T12M, ink.text))
            .child(
                theme::btn_sm("New bot", Some((&theme::PLUS, 14.0)), true, ink)
                    .on_press(|s: &mut State| state::open_new(s)),
            ),
    );
    if s.daemon.supports_teams() {
        let open = s.bots.teams.open;
        column = column.child(
            Button::new(if open { "Back to bots" } else { "Teams" })
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::ExtraLarge)
                .icon(&theme::USERS)
                .help(if open {
                    "Return to the selected bot"
                } else {
                    "Open team runs and presets"
                })
                .on_press(team_runs::toggle)
                .build(&s.editor.kit)
                .key("bots-teams")
                .w_full()
                .fill(if open {
                    ink.accent.alpha(0.16)
                } else {
                    ink.text.alpha(0.08)
                }),
        );
    }
    if let Some(error) = &s.bots.error {
        column = column.child(theme::txt(error, T11, ink.danger).w_full().wrap_anywhere());
    }
    if !s.bots.loaded {
        return column.child(theme::txt("Loading bots…", T12, ink.muted));
    }
    if s.bots.list.is_empty() {
        return column
            .child(theme::txt("No bots yet.", T14M, ink.text))
            .child(
                theme::txt(
                    "New bot creates one with a home, a purpose, and a chat.",
                    T12,
                    ink.muted,
                )
                .w_full()
                .wrap(),
            );
    }
    let mut rows = col().w_full().gap(2.0).scroll(ScrollSpec {
        stick_bottom: false,
    });
    for entry in &s.bots.list {
        let bot_id = entry.bot.id.clone();
        let active = s.bots.selected.as_deref() == Some(bot_id.as_str());
        let mut item = row()
            .key(format!("bot:{}", entry.bot.id))
            .w_full()
            .h(34.0)
            .px(6.0)
            .gap(8.0)
            .items_center()
            .radius(6.0)
            .role("button")
            .label(&entry.bot.name)
            .help(&entry.bot.name)
            .hover(ink.text.alpha(0.06))
            .press(ink.text.alpha(0.10))
            .on_press(move |s: &mut State| state::select_bot(s, &bot_id));
        if active {
            item = item.fill(ink.text.alpha(0.08));
        }
        item = item.child(super::roster_avatar(entry, ink)).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    theme::txt(&entry.bot.name, T12M, ink.text)
                        .w_full()
                        .truncate(),
                )
                .child(
                    theme::txt(&entry.bot.agent_label, T11, ink.muted)
                        .w_full()
                        .truncate(),
                ),
        );
        if entry.needs_you > 0 {
            item = item.child(
                theme::txt(&entry.needs_you.to_string(), T11M_LH, ink.white)
                    .px(5.0)
                    .radius(8.0)
                    .fill(ink.accent),
            );
        }
        rows = rows.child(item);
    }
    column.child(rows)
}
