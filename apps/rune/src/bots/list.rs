//! The Bots view's left column: teams above the bots, each row with its avatar
//! stack or avatar, status dot, and Needs-you badge.

use protocol::team::{TeamMember, TeamPreset};
use rune::{El, ScrollSpec, col, el, row};

use crate::State;
use crate::bots::{state, team_form, team_presets, team_runs};
use crate::theme::{self, Ink, T11, T11M_LH, T12, T12M, T14M};

pub fn panel(s: &State, ink: &Ink) -> El {
    let mut content = col().w_full().gap(2.0);
    if s.daemon.supports_teams() {
        content = content.child(teams_section(s, ink));
    }
    content = content.child(bots_section(ink));
    if let Some(error) = &s.bots.error {
        content = content.child(theme::txt(error, T11, ink.danger).w_full().wrap_anywhere());
    }
    if !s.bots.loaded {
        content = content.child(theme::txt("Loading bots…", T12, ink.muted));
    } else if s.bots.list.is_empty() {
        content = content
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
    } else {
        let mut rows = col().w_full().gap(2.0);
        for entry in &s.bots.list {
            rows = rows.child(bot_row(s, ink, entry));
        }
        content = content.child(rows);
    }
    col()
        .key("bots-list")
        .w(232.0)
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(4.0)
        .child(content.grow(1.0).min_h(0.0).scroll(ScrollSpec {
            stick_bottom: false,
        }))
}

fn section_header(
    label: &str,
    action: &str,
    on_press: impl Fn(&mut State) + 'static,
    ink: &Ink,
) -> El {
    row()
        .w_full()
        .h(30.0)
        .items_center()
        .justify_between()
        .padding(4.0)
        .child(theme::txt(label, T12M, ink.text))
        .child(theme::btn_sm(action, Some((&theme::PLUS, 14.0)), true, ink).on_press(on_press))
}

fn teams_section(s: &State, ink: &Ink) -> El {
    let mut section = col().w_full().gap(2.0).child(section_header(
        "Teams",
        "New team",
        team_form::open_new,
        ink,
    ));
    let presets = s.bots.teams.presets.rows();
    if presets.is_empty() {
        return section.child(
            theme::txt(
                "No teams yet. Create one to chat with several bots at once.",
                T11,
                ink.muted,
            )
            .w_full()
            .wrap(),
        );
    }
    for row_info in presets {
        let preset = &row_info.preset;
        let team_id = preset.id.clone();
        let members = team_members(preset);
        let active =
            s.bots.teams.open && s.bots.teams.selected_team.as_deref() == Some(preset.id.as_str());
        let mut item = row()
            .key(format!("team:{}", preset.id))
            .w_full()
            .h(40.0)
            .px(6.0)
            .gap(8.0)
            .items_center()
            .radius(6.0)
            .role("button")
            .label(&preset.name)
            .hover(ink.text.alpha(0.06))
            .press(ink.text.alpha(0.10))
            .on_press(move |s: &mut State| team_runs::select_team(s, &team_id));
        if active {
            item = item.fill(ink.text.alpha(0.08));
        }
        item = item.child(member_stack(ink, &members, 20.0, 12.0)).child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    theme::txt(&preset.name, T12M, ink.text)
                        .w_full()
                        .truncate()
                        // Only a cut name needs a tooltip; a whole one only
                        // covered New bot under it.
                        .help_when_truncated(preset.name.clone()),
                )
                .child(
                    theme::txt(&member_count(members.len()), T11, ink.muted)
                        .w_full()
                        .truncate(),
                ),
        );
        section = section.child(item);
    }
    if let Some(before) = s.bots.teams.presets.next() {
        section = section.child(
            theme::btn_sm("More teams", None, false, ink)
                .on_press(move |s: &mut State| team_presets::load(s, Some(before))),
        );
    }
    section
}

fn bots_section(ink: &Ink) -> El {
    col()
        .w_full()
        .pt(10.0)
        .child(section_header("Bots", "New bot", state::open_new, ink))
}

/// "1 member" or "N members".
pub(super) fn member_count(count: usize) -> String {
    if count == 1 {
        "1 member".into()
    } else {
        format!("{count} members")
    }
}

fn bot_row(s: &State, ink: &Ink, entry: &protocol::bot::BotListEntry) -> El {
    let bot_id = entry.bot.id.clone();
    let active = !s.bots.teams.open && s.bots.selected.as_deref() == Some(bot_id.as_str());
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
                    .truncate()
                    .help_when_truncated(entry.bot.name.clone()),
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
    item
}

/// A team's members, derived from its roles for a record that predates them.
pub(super) fn team_members(preset: &TeamPreset) -> Vec<TeamMember> {
    if preset.members.is_empty() {
        preset
            .roles
            .iter()
            .filter(|(_, role)| !role.bot_id.is_empty())
            .map(|(_, role)| TeamMember {
                bot_id: role.bot_id.clone(),
                name: role.name.clone(),
                role: String::new(),
                instructions: String::new(),
            })
            .collect()
    } else {
        preset.members.clone()
    }
}

/// Up to three member avatars, each overlapping the previous, or a users tile.
pub(super) fn member_stack(ink: &Ink, members: &[TeamMember], size: f32, step: f32) -> El {
    let shown: Vec<&TeamMember> = members.iter().take(3).collect();
    if shown.is_empty() {
        return el()
            .key("team-members-none")
            .size(size, size)
            .radius(size * 0.32)
            .fill(ink.text.alpha(0.08))
            .center()
            .child(theme::ic(&theme::USERS, (size * 0.6).round(), ink.muted));
    }
    let width = size + step * (shown.len() as f32 - 1.0);
    let mut stack = el().w(width).h(size);
    for (index, member) in shown.iter().enumerate() {
        stack = stack.child(
            el().key(format!("team-member:{}", member.bot_id))
                .absolute(index as f32 * step, 0.0)
                .size(size, size)
                .radius(size * 0.32)
                .border(1.5, ink.bg)
                .child(super::avatar(ink, Some(&member.bot_id), &member.name, size)),
        );
    }
    stack
}
