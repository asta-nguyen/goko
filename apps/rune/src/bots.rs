//! The Bots view: the Teams and bots list beside the selected team's page, or
//! the selected bot's header and Home, Chat, and Settings tabs, with the team
//! and bot forms and the delete confirmations.

pub mod chat;
pub(crate) mod copy;
pub mod create;
pub mod home;
pub(crate) mod links;
pub mod list;
pub mod project_runs;
pub(crate) mod project_skills;
pub mod state;
pub(crate) mod team_chat;
pub(crate) mod team_chat_start;
pub(crate) mod team_form;
pub(crate) mod team_presets;
pub(crate) mod team_runs;
pub(crate) mod team_thread_project;

pub use state::BotsState;

use protocol::bot::{BotChoice, BotListEntry, BotUsage, TurnStatus};
use rune::{Color, El, TextStyle, Tx, col, el, row};

use crate::State;
use crate::theme::{self, Ink, T12, T12M, T14M};

const TABS: [(&str, state::BotTab); 3] = [
    ("Home", state::BotTab::Home),
    ("Chat", state::BotTab::Chat),
    ("Settings", state::BotTab::Settings),
];
const RUNS_TAB: (&str, state::BotTab) = ("Project runs", state::BotTab::ProjectRuns);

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
                "Bots need gokod 0.3.0 or newer. Update Goko, then restart the app. Goko never \
                 restarts a daemon that may own sessions.",
                T12,
                ink.muted,
            ));
    }
    row()
        .key("bots-workspace")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(list::panel(s, ink))
        .child(el().w(1.0).h_full().fill(ink.border))
        .child(
            if s.bots.teams.open
                && s.daemon.supports_teams()
                && !matches!(
                    s.bots.dialog,
                    Some(state::Dialog::Create(_) | state::Dialog::Delete { .. })
                )
            {
                team_runs::view(s, ink)
            } else {
                main_panel(s, ink)
            },
        )
}

fn main_panel(s: &State, ink: &Ink) -> El {
    let column = col()
        .key("bots-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0);
    match &s.bots.dialog {
        Some(state::Dialog::Create(form)) => return column.child(create::form_view(s, ink, form)),
        Some(state::Dialog::Delete {
            bot_id,
            delete_home,
        }) => return column.child(create::delete_view(s, ink, bot_id, *delete_home)),
        _ => {}
    }
    let Some(entry) = s.bots.selected_entry() else {
        return column
            .center()
            .gap(8.0)
            .child(theme::ic(&theme::BOT, 28.0, ink.muted))
            .child(theme::txt("No bot yet", T14M, ink.text))
            .child(theme::txt(
                "Create a bot to give it a home, a purpose, and a chat.",
                T12,
                ink.muted,
            ))
            .child(
                rune_kit::Button::new("New bot")
                    .icon(&theme::PLUS)
                    .variant(rune_kit::ButtonVariant::Submit)
                    .on_press(|s: &mut State| state::open_new(s))
                    .build(&s.editor.kit),
            );
    };
    let body = match s.bots.tab {
        state::BotTab::Home => home::view(s, ink),
        state::BotTab::Chat => chat::view(s, ink),
        state::BotTab::Settings => create::settings_view(s, ink),
        state::BotTab::ProjectRuns if s.daemon.supports_project_runs() => {
            project_runs::view(s, ink)
        }
        state::BotTab::ProjectRuns => home::view(s, ink),
    };
    column
        .child(header(s, ink, entry))
        .child(el().w_full().h(1.0).fill(ink.border))
        .child(body)
}

fn header(s: &State, ink: &Ink, entry: &BotListEntry) -> El {
    let bot = &entry.bot;
    let options = s
        .bots
        .options
        .get(&bot.agent_id)
        .and_then(state::AgentOptionsState::options);
    let choice_name = |value: &str, choices: &[BotChoice]| {
        choices
            .iter()
            .find(|choice| choice.value == value)
            .map_or_else(|| value.to_owned(), |choice| choice.name.clone())
    };
    let mut parts = vec![
        bot.agent_label.clone(),
        bot.model.as_deref().map_or_else(
            || "Default model".into(),
            |value| choice_name(value, options.map_or(&[], |options| &options.models)),
        ),
    ];
    if let Some(effort) = bot.effort.as_deref() {
        parts.push(choice_name(
            effort,
            options.map_or(&[], |options| &options.efforts),
        ));
    }
    if let Some(usage) = s.bots.usage.get(&bot.chat_id) {
        parts.push(usage_text(usage));
    }
    let (glyph, glyph_color) = theme::agent_glyph(Some(&bot.agent_id), ink);
    let mut details = row()
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .items_center()
        .child(theme::ic(glyph, 12.0, glyph_color).a11y_hidden());
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            details = details.child(theme::txt("·", T12, ink.muted));
        }
        details = details.child(theme::line(part, T12, ink.muted));
    }
    let mut entries = TABS.to_vec();
    if s.daemon.supports_project_runs() {
        entries.insert(2, RUNS_TAB);
    }
    let selected = entries.iter().position(|(_, tab)| *tab == s.bots.tab);
    let labels: Vec<&str> = entries.iter().map(|(label, _)| *label).collect();
    let tabs_w = if entries.len() == 4 { 400.0 } else { 240.0 };
    // Filling a box that prefers `tabs_w` and gives way in a narrow window,
    // so the segments shrink with it instead of running past the view.
    let tabs = rune_kit::SegmentedControl::new(&labels, selected)
        .label("Bot view")
        .width(None)
        .on_pick(move |s: &mut State, index: usize, _tx: &mut Tx| {
            if let Some((_, tab)) = entries.get(index) {
                state::set_tab(s, *tab);
            }
        })
        .build(&s.editor.kit);
    col()
        .key("bots-header")
        .w_full()
        .px(20.0)
        .pt(14.0)
        .pb(12.0)
        .gap(6.0)
        .child(
            // The view tabs drop under the name when the two don't fit side
            // by side; the name then cuts with "…" on its own line.
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .shrink()
                        .gap(8.0)
                        .items_center()
                        .child(avatar(ink, Some(&bot.id), &bot.name, 32.0))
                        .child(theme::line(&bot.name, T14M, ink.text))
                        .child(status_chip(entry, ink)),
                )
                .child(row().w(tabs_w).min_w(0.0).shrink().child(tabs)),
        )
        .child(details)
}

fn usage_text(usage: &BotUsage) -> String {
    let count = |tokens| {
        if tokens < 1000 {
            format!("{tokens}")
        } else {
            format!("{}k", tokens / 1000 + u64::from(tokens % 1000 >= 500))
        }
    };
    let mut text = format!("{} / {} context", count(usage.used), count(usage.size));
    if let Some(cost) = &usage.cost {
        if cost.currency == "USD" {
            text.push_str(&format!(" · ${:.2}", cost.amount));
        } else {
            text.push_str(&format!(" · {:.2} {}", cost.amount, cost.currency));
        }
    }
    text
}

/// A pill: `text` in `color` on a faint wash of it.
pub fn chip(text: &str, color: Color) -> El {
    theme::txt(text, T12M, color)
        .px(6.0)
        .py(2.0)
        .radius(6.0)
        .fill(color.alpha(0.12))
}

fn status_chip(entry: &BotListEntry, ink: &Ink) -> El {
    let (text, color) = status(entry, ink);
    chip(text, color)
}

fn status(entry: &BotListEntry, ink: &Ink) -> (&'static str, Color) {
    match entry.turn.as_ref().map(|turn| turn.status) {
        Some(TurnStatus::Running) => ("running", ink.accent),
        Some(TurnStatus::WaitingPermission) => ("waiting for you", ink.warning),
        Some(TurnStatus::Error) => ("error", ink.danger),
        _ if entry.bot.paused => ("paused", ink.muted),
        _ => ("idle", ink.muted),
    }
}

pub(super) fn avatar(ink: &Ink, id: Option<&str>, name: &str, size: f32) -> El {
    // Use the bot ID rather than the provider or display name so renames keep the hue.
    const PALETTE: [(&str, &str); 8] = [
        ("#cfe5fa", "#254665"),
        ("#c4e8dc", "#244a43"),
        ("#f9dfbc", "#593b24"),
        ("#efd6e9", "#52354e"),
        ("#dbebc6", "#3c4927"),
        ("#f8d8cf", "#5a3734"),
        ("#dcdff5", "#3a4062"),
        ("#f2e6b0", "#493e20"),
    ];
    let hash = id
        .unwrap_or(name)
        .bytes()
        .fold(2_166_136_261_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
        });
    let (light, dark) = PALETTE[hash as usize % PALETTE.len()];
    let fill = theme::c(if ink.dark { dark } else { light });
    let face = name
        .chars()
        .find(|ch| ch.is_alphanumeric())
        .and_then(|ch| ch.to_uppercase().next())
        .map_or_else(
            || theme::ic(&theme::BOT, size * 0.55, ink.text),
            |initial| {
                let style = TextStyle::new((size * 0.46).round(), 600.0).lh(size * 0.6);
                theme::txt(&initial.to_string(), style, ink.text)
            },
        );
    el().key("bot-avatar")
        .size(size, size)
        .radius(size * 0.32)
        .fill(fill)
        .center()
        .a11y_hidden()
        .child(face)
}

pub(super) fn roster_avatar(entry: &BotListEntry, ink: &Ink) -> El {
    let (_, color) = status(entry, ink);
    el().size(28.0, 28.0)
        .child(avatar(ink, Some(&entry.bot.id), &entry.bot.name, 26.0))
        .child(
            el().absolute(19.0, 19.0)
                .size(9.0, 9.0)
                .radius(4.5)
                .fill(color)
                .border(1.5, ink.bg),
        )
}
