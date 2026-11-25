//! The team form: a new team or the selected team's settings.

use std::collections::HashSet;

use super::state;
use super::team_presets::{self, Pending};
use protocol::bot::BotInfo;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::{El, ScrollSpec, Tx, col, el, row};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, IconButton, IconButtonVariant,
    TextArea, TextInput,
};

use crate::State;
use crate::settings::field;
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

const INSTRUCTIONS_CAP: usize = 2048;
const ROLES: [(TeamRole, &str); 3] = [
    (TeamRole::Pm, "Lead"),
    (TeamRole::Dev, "Dev"),
    (TeamRole::Qa, "QA"),
];

pub(crate) struct TeamDraft {
    pub(crate) existing: Option<TeamPreset>,
    pub(crate) name: TextEdit,
    pub(crate) members: Vec<DraftMember>,
    pub(crate) lead: Option<String>,
    pub(crate) dev: Option<String>,
    pub(crate) qa: Option<String>,
    pub(crate) instructions: TextEdit,
    pub(crate) pending_member: bool,
    pub(crate) confirm_delete: bool,
    add_picker: ComboboxState,
    role_pickers: [ComboboxState; 3],
}

pub(crate) struct DraftMember {
    pub(crate) bot_id: String,
    pub(crate) name: String,
    pub(crate) role: TextEdit,
}

impl TeamDraft {
    fn new() -> Self {
        Self {
            existing: None,
            name: TextEdit::new(""),
            members: Vec::new(),
            lead: None,
            dev: None,
            qa: None,
            instructions: TextEdit::new(""),
            pending_member: false,
            confirm_delete: false,
            add_picker: ComboboxState::default(),
            role_pickers: Default::default(),
        }
    }

    fn from_preset(preset: &TeamPreset) -> Self {
        let mut members: Vec<TeamMember> = if preset.members.is_empty() {
            preset
                .roles
                .iter()
                .filter(|(_, role)| !role.bot_id.is_empty())
                .map(|(_, role)| TeamMember {
                    bot_id: role.bot_id.clone(),
                    name: role.name.clone(),
                    role: String::new(),
                })
                .collect()
        } else {
            preset.members.clone()
        };
        members.retain(|member| !member.bot_id.is_empty());
        let ids: HashSet<&str> = members
            .iter()
            .map(|member| member.bot_id.as_str())
            .collect();
        let role = |snapshot: &TeamRoleSnapshot| {
            (!snapshot.bot_id.is_empty() && ids.contains(snapshot.bot_id.as_str()))
                .then(|| snapshot.bot_id.clone())
        };
        let lead = role(&preset.roles.pm);
        let dev = role(&preset.roles.dev);
        let qa = role(&preset.roles.qa);
        Self {
            existing: Some(preset.clone()),
            name: TextEdit::new(&preset.name),
            members: members
                .into_iter()
                .map(|member| DraftMember {
                    bot_id: member.bot_id,
                    name: member.name,
                    role: TextEdit::new(&member.role),
                })
                .collect(),
            lead,
            dev,
            qa,
            instructions: TextEdit::new(&preset.instructions),
            pending_member: false,
            confirm_delete: false,
            add_picker: ComboboxState::default(),
            role_pickers: Default::default(),
        }
    }

    fn snapshot(&self, id: &Option<String>) -> TeamRoleSnapshot {
        let name = id
            .as_ref()
            .and_then(|id| self.members.iter().find(|member| &member.bot_id == id))
            .map_or_else(String::new, |member| member.name.clone());
        TeamRoleSnapshot {
            bot_id: id.clone().unwrap_or_default(),
            name,
            guidance: String::new(),
        }
    }

    fn roles(&self) -> TeamRoles<TeamRoleSnapshot> {
        TeamRoles {
            pm: self.snapshot(&self.lead),
            dev: self.snapshot(&self.dev),
            qa: self.snapshot(&self.qa),
        }
    }

    fn changed(&self) -> bool {
        let Some(preset) = &self.existing else {
            return true;
        };
        if self.name.text.trim() != preset.name || self.instructions.text != preset.instructions {
            return true;
        }
        let known_members: Vec<(&str, &str)> = if preset.members.is_empty() {
            preset
                .roles
                .iter()
                .filter(|(_, role)| !role.bot_id.is_empty())
                .map(|(_, role)| (role.bot_id.as_str(), ""))
                .collect()
        } else {
            preset
                .members
                .iter()
                .map(|member| (member.bot_id.as_str(), member.role.as_str()))
                .collect()
        };
        let current: Vec<(&str, &str)> = self
            .members
            .iter()
            .map(|member| (member.bot_id.as_str(), member.role.text.as_str()))
            .collect();
        if known_members != current {
            return true;
        }
        self.snapshot(&self.lead).bot_id != preset.roles.pm.bot_id
            || self.snapshot(&self.dev).bot_id != preset.roles.dev.bot_id
            || self.snapshot(&self.qa).bot_id != preset.roles.qa.bot_id
    }

    fn disabled_reason(&self, busy: bool) -> Option<&'static str> {
        if busy {
            return Some("Saving…");
        }
        if self.name.text.trim().is_empty() {
            return Some("Name the team first");
        }
        if self.members.is_empty() {
            return Some("Add at least one bot");
        }
        if self.lead.is_none() {
            return Some("Choose a lead");
        }
        let picked: Vec<&str> = [&self.lead, &self.dev, &self.qa]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        if picked.iter().collect::<HashSet<_>>().len() != picked.len() {
            return Some("Lead, Dev and QA must be different members");
        }
        if self.instructions.text.len() > INSTRUCTIONS_CAP {
            return Some("Team instructions are over 2048 bytes");
        }
        if self.existing.is_some() && !self.changed() {
            return Some("Change something to save");
        }
        None
    }
}

pub(crate) fn open_new(s: &mut State) {
    s.bots.teams.form = Some(TeamDraft::new());
    s.bots.teams.open = true;
    s.bots.teams.error = None;
    s.bots.teams.thread.start = None;
    s.bots.dialog = None;
    s.bots.dialog_error = None;
}

pub(crate) fn open_edit(s: &mut State, preset: &TeamPreset) {
    s.bots.teams.form = Some(TeamDraft::from_preset(preset));
    s.bots.teams.open = true;
    s.bots.teams.error = None;
    s.bots.teams.thread.start = None;
    s.bots.dialog = None;
    s.bots.dialog_error = None;
}

pub(super) fn open_selected(s: &mut State) {
    let Some(id) = s.bots.teams.selected_team.clone() else {
        return;
    };
    let Some(preset) = s.bots.teams.presets.find(&id).map(|row| row.preset.clone()) else {
        return;
    };
    open_edit(s, &preset);
}

pub(crate) fn close(s: &mut State) {
    s.bots.teams.form = None;
    s.bots.teams.error = None;
    if s.bots.teams.selected_team.is_none() {
        s.bots.teams.open = false;
        s.bots.ensure_selection();
    }
}

pub(super) fn cancel_create(s: &mut State) {
    if let Some(form) = &mut s.bots.teams.form {
        form.pending_member = false;
    }
}

/// Add the bot a pending Create bot form returned, keeping the team draft.
pub(super) fn take_created_bot(s: &mut State, bot: &BotInfo) -> bool {
    let Some(form) = &mut s.bots.teams.form else {
        return false;
    };
    if !form.pending_member {
        return false;
    }
    form.pending_member = false;
    if !form.members.iter().any(|member| member.bot_id == bot.id) {
        form.members.push(DraftMember {
            bot_id: bot.id.clone(),
            name: bot.name.clone(),
            role: TextEdit::new(""),
        });
    }
    s.bots.dialog = None;
    s.bots.dialog_error = None;
    true
}

pub(crate) fn add_member(s: &mut State, bot_id: &str) {
    let name = s
        .bots
        .entry(bot_id)
        .map_or_else(|| bot_id.to_owned(), |entry| entry.bot.name.clone());
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    if form.members.iter().any(|member| member.bot_id == bot_id) {
        return;
    }
    form.members.push(DraftMember {
        bot_id: bot_id.to_owned(),
        name,
        role: TextEdit::new(""),
    });
}

fn remove_member(s: &mut State, bot_id: &str) {
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    form.members.retain(|member| member.bot_id != bot_id);
    for role in [&mut form.lead, &mut form.dev, &mut form.qa] {
        if role.as_deref() == Some(bot_id) {
            *role = None;
        }
    }
}

pub(crate) fn set_role(s: &mut State, role: TeamRole, bot_id: Option<&str>) {
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    let slot = match role {
        TeamRole::Pm => &mut form.lead,
        TeamRole::Dev => &mut form.dev,
        TeamRole::Qa => &mut form.qa,
    };
    *slot = bot_id.map(str::to_owned);
}

pub(crate) fn save(s: &mut State) {
    let busy = s.bots.teams.presets.busy();
    let action = {
        let Some(form) = &s.bots.teams.form else {
            return;
        };
        if form.disabled_reason(busy).is_some() {
            return;
        }
        TeamPresetAction::Save {
            preset_id: form.existing.as_ref().map(|preset| preset.id.clone()),
            revision: form.existing.as_ref().map(|preset| preset.revision),
            name: form.name.text.trim().into(),
            roles: Box::new(form.roles()),
            members: form
                .members
                .iter()
                .map(|member| TeamMember {
                    bot_id: member.bot_id.clone(),
                    name: member.name.clone(),
                    role: member.role.text.trim().to_owned(),
                })
                .collect(),
            instructions: form.instructions.text.clone(),
        }
    };
    team_presets::act(s, Pending::Saved, action);
}

pub(crate) fn export(s: &mut State) {
    let action = {
        let Some(form) = &s.bots.teams.form else {
            return;
        };
        let Some(preset) = &form.existing else {
            return;
        };
        TeamPresetAction::Export {
            preset_id: preset.id.clone(),
            revision: preset.revision,
        }
    };
    team_presets::act(s, Pending::Export, action);
}

fn confirm_delete(s: &mut State) {
    if let Some(form) = &mut s.bots.teams.form {
        form.confirm_delete = true;
    }
}

fn cancel_delete(s: &mut State) {
    if let Some(form) = &mut s.bots.teams.form {
        form.confirm_delete = false;
    }
}

fn remove(s: &mut State) {
    let Some((preset_id, revision)) = s.bots.teams.form.as_ref().and_then(|form| {
        form.existing
            .as_ref()
            .map(|preset| (preset.id.clone(), preset.revision))
    }) else {
        return;
    };
    team_presets::act(
        s,
        Pending::Removed(preset_id.clone()),
        TeamPresetAction::Remove {
            preset_id,
            revision,
        },
    );
}

pub(super) fn on_saved(s: &mut State, preset: &TeamPreset) {
    s.bots.teams.form = None;
    s.bots.teams.presets.put(preset);
    s.bots.teams.open = true;
    s.bots.teams.selected_team = Some(preset.id.clone());
    s.bots.teams.selected = None;
    s.bots.teams.detail = None;
    s.bots.teams.evidence = None;
    s.bots.teams.selected_attempt = None;
    s.bots.teams.chat = None;
    s.bots.teams.chat_bot = None;
    s.bots.selected = None;
    s.bots.dialog = None;
    s.bots.dialog_error = None;
    s.bots.teams.pane = super::team_runs::TeamPane::Chat;
    if s.daemon.supports_teams() && s.data.connected {
        super::team_chat::select_team(s, &preset.id);
    } else {
        super::team_chat::reset(s);
        s.bots.teams.thread.team_id = Some(preset.id.clone());
    }
}

pub(super) fn on_removed(s: &mut State, preset_id: &str) {
    s.bots.teams.form = None;
    s.bots.teams.presets.remove(preset_id);
    s.bots.teams.selected = None;
    s.bots.teams.detail = None;
    s.bots.teams.evidence = None;
    s.bots.teams.selected_attempt = None;
    s.bots.teams.chat = None;
    s.bots.teams.chat_bot = None;
    if s.bots.teams.selected_team.as_deref() == Some(preset_id) {
        s.bots.teams.selected_team = None;
        s.bots.teams.open = false;
        super::team_chat::reset(s);
    }
    if !s.bots.teams.open {
        s.bots.ensure_selection();
    }
}

fn section(title: &str, ink: &Ink, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(theme::txt(title, T12M, ink.text))
        .child(
            body.w_full()
                .padding(16.0)
                .radius(8.0)
                .border(1.0, ink.border)
                .fill(ink.panel),
        )
}

pub(super) fn view(s: &State, ink: &Ink, form: &TeamDraft, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let mut content = col().w_full().max_w(640.0).gap(20.0);
    let title = form.existing.as_ref().map_or_else(
        || "New team".to_owned(),
        |preset| format!("{} settings", preset.name),
    );
    let mut title_row = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(
            theme::txt(&title, T14M, ink.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if form.existing.is_none() {
        title_row = title_row.child(busy_button(
            Button::new("Import team file")
                .variant(ButtonVariant::Outline)
                .icon(&theme::FILE_UP)
                .on_press_tx(team_presets::pick_import),
            s.bots.teams.presets.busy(),
            kit,
        ));
    }
    content = content.child(title_row);
    content = content.child(section(
        "Name",
        ink,
        field(
            "Team name",
            "Shown in the sidebar and the team header.",
            TextInput::new(&form.name)
                .placeholder("Team name")
                .width(None)
                .on_edit(|s: &mut State| &mut s.bots.teams.form.as_mut().unwrap().name)
                .build(kit),
            ink,
        ),
    ));
    content = content.child(section("Members", ink, members_view(s, ink, form, layer)));
    content = content.child(section("Roles", ink, roles_view(s, ink, form, layer)));
    content = content.child(section(
        "Team instructions",
        ink,
        instructions_view(s, ink, form),
    ));
    if form.existing.is_some() {
        content = content.child(section(
            "Share",
            ink,
            col().w_full().gap(8.0).child(busy_button(
                Button::new("Export team file")
                    .variant(ButtonVariant::Outline)
                    .icon(&theme::FILE_DOWN)
                    .on_press(export),
                s.bots.teams.presets.busy(),
                kit,
            )),
        ));
        content = content.child(section("Danger zone", ink, danger_view(s, ink, form)));
    }

    let scroller = col()
        .key("team-form")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .padding(24.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content);
    let page = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(scroller)
        .child(footer(s, ink, form));
    rune_kit::root(page, std::mem::take(layer))
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
}

fn members_view(s: &State, ink: &Ink, form: &TeamDraft, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let mut members = col().w_full().gap(10.0);
    if form.members.is_empty() {
        members = members.child(theme::txt(
            "No members yet. Add a bot below.",
            T11,
            ink.muted,
        ));
    }
    for (index, member) in form.members.iter().enumerate() {
        let bot_id = member.bot_id.clone();
        let name = member.name.clone();
        members = members.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(super::avatar(ink, Some(&member.bot_id), &member.name, 22.0))
                .child(theme::txt(&member.name, T12M, ink.text).w(150.0).truncate())
                .child(
                    TextArea::new(&member.role)
                        .placeholder("Role in this team (optional)")
                        .width(None)
                        .auto_grow(1, 1)
                        .on_edit(move |s: &mut State| {
                            &mut s.bots.teams.form.as_mut().unwrap().members[index].role
                        })
                        .build(kit)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    IconButton::new(&theme::X)
                        .variant(IconButtonVariant::Ghost)
                        .label(format!("Remove {name}"))
                        .on_press(move |s: &mut State| remove_member(s, &bot_id))
                        .build(kit),
                ),
        );
    }
    let choices: Vec<ComboboxOption> = s
        .bots
        .list
        .iter()
        .filter(|entry| {
            !form
                .members
                .iter()
                .any(|member| member.bot_id == entry.bot.id)
        })
        .map(|entry| ComboboxOption::new(&entry.bot.id, &entry.bot.name))
        .collect();
    let mut add = row().w_full().gap(8.0).items_center();
    if !s.bots.loaded {
        add = add.child(
            theme::txt("Loading bots…", T11, ink.muted)
                .grow(1.0)
                .min_w(0.0),
        );
    } else if choices.is_empty() {
        let text = if s.bots.list.is_empty() {
            "No bots yet. Create one."
        } else {
            "Every bot is already a member."
        };
        add = add.child(theme::txt(text, T11, ink.muted).grow(1.0).min_w(0.0));
    } else {
        add = add
            .child(theme::txt("Add a bot", T12M, ink.text).w(150.0))
            .child(
                Combobox::new(
                    "team-add-member",
                    &form.add_picker,
                    &choices,
                    |s: &mut State| &mut s.bots.teams.form.as_mut().unwrap().add_picker,
                )
                .label("Add a bot")
                .current(None)
                .width(260.0)
                .on_choose(|s: &mut State, id: &str, _: &mut Tx| add_member(s, id))
                .build(kit, layer),
            );
    }
    members = members.child(
        add.child(
            Button::new("Create bot")
                .variant(ButtonVariant::Outline)
                .icon(&theme::PLUS)
                .on_press(|s: &mut State| {
                    if let Some(form) = &mut s.bots.teams.form {
                        form.pending_member = true;
                    }
                    s.bots.teams.error = None;
                    state::open_new(s);
                })
                .build(kit),
        ),
    );
    members
}

fn roles_view(s: &State, ink: &Ink, form: &TeamDraft, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let mut choices = vec![ComboboxOption::new("", "None")];
    choices.extend(
        form.members
            .iter()
            .map(|member| ComboboxOption::new(&member.bot_id, &member.name)),
    );
    let mut body = col().w_full().gap(12.0);
    for (index, (role, label)) in ROLES.into_iter().enumerate() {
        let current = match role {
            TeamRole::Pm => form.lead.as_deref(),
            TeamRole::Dev => form.dev.as_deref(),
            TeamRole::Qa => form.qa.as_deref(),
        };
        body = body.child(
            row()
                .gap(12.0)
                .items_center()
                .child(theme::txt(label, T12M, ink.text).w(60.0))
                .child(
                    Combobox::new(
                        format!("team-role-{index}"),
                        &form.role_pickers[index],
                        &choices,
                        move |s: &mut State| {
                            &mut s.bots.teams.form.as_mut().unwrap().role_pickers[index]
                        },
                    )
                    .label(label)
                    .current(Some(current.unwrap_or("")))
                    .width(260.0)
                    .on_choose(move |s: &mut State, id: &str, _: &mut Tx| {
                        set_role(s, role, (!id.is_empty()).then_some(id))
                    })
                    .build(kit, layer),
                ),
        );
    }
    body.child(theme::txt(
        "The lead answers messages that mention no one. Dev and QA are needed for code tasks.",
        T11,
        ink.muted,
    ))
}

fn instructions_view(s: &State, ink: &Ink, form: &TeamDraft) -> El {
    let count = form.instructions.text.len();
    let over = count > INSTRUCTIONS_CAP;
    col()
        .w_full()
        .gap(6.0)
        .child(
            TextArea::new(&form.instructions)
                .placeholder(
                    "How this team works, e.g. The lead clarifies the request, Dev fixes it, QA \
                     checks the tests.",
                )
                .width(None)
                .auto_grow(3, 10)
                .invalid(over)
                .on_edit(|s: &mut State| &mut s.bots.teams.form.as_mut().unwrap().instructions)
                .build(&s.editor.kit),
        )
        .child(row().w_full().justify_end().child(theme::txt(
            &format!("{count}/{INSTRUCTIONS_CAP}"),
            T11,
            if over { ink.danger } else { ink.muted },
        )))
}

fn danger_view(s: &State, ink: &Ink, form: &TeamDraft) -> El {
    let kit = &s.editor.kit;
    let busy = s.bots.teams.presets.busy();
    let name = form
        .existing
        .as_ref()
        .map_or("this team", |preset| preset.name.as_str());
    if form.confirm_delete {
        return col()
            .w_full()
            .gap(8.0)
            .padding(10.0)
            .radius(8.0)
            .border(1.0, ink.danger.alpha(0.4))
            .child(theme::txt(
                &format!("Delete {name}? Bots and their chats are kept."),
                T12,
                ink.text,
            ))
            .child(
                row()
                    .gap(8.0)
                    .child(busy_button(
                        Button::new("Delete team")
                            .variant(ButtonVariant::Danger)
                            .on_press(remove),
                        busy,
                        kit,
                    ))
                    .child(busy_button(
                        Button::new("Keep team")
                            .variant(ButtonVariant::Outline)
                            .on_press(cancel_delete),
                        busy,
                        kit,
                    )),
            );
    }
    col().w_full().gap(10.0).child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(theme::txt("Delete this team", T12M, ink.text))
                    .child(theme::txt("Bots and their chats are kept.", T12, ink.muted)),
            )
            .child(busy_button(
                Button::new("Delete team")
                    .variant(ButtonVariant::Outline)
                    .on_press(confirm_delete),
                busy,
                kit,
            )),
    )
}

fn busy_button(button: Button, busy: bool, kit: &rune_kit::Kit) -> El {
    let mut button = button.disabled(busy);
    if busy {
        button = button.help("Wait for the current change to finish");
    }
    button.build(kit)
}

fn footer(s: &State, ink: &Ink, form: &TeamDraft) -> El {
    let kit = &s.editor.kit;
    let reason = form.disabled_reason(s.bots.teams.presets.busy());
    let note = match &s.bots.teams.error {
        Some(error) => theme::txt(error, T12, ink.danger),
        None => el(),
    };
    let mut primary = Button::new(if form.existing.is_some() {
        "Save"
    } else {
        "Create team"
    })
    .variant(ButtonVariant::Submit)
    .disabled(reason.is_some());
    if let Some(reason) = reason {
        primary = primary.help(reason);
    }
    row()
        .key("team-form-footer")
        .w_full()
        .px(24.0)
        .py(12.0)
        .gap(8.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], ink.border)
        .child(note.grow(1.0).min_w(0.0).wrap())
        .child(busy_button(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(close),
            s.bots.teams.presets.busy(),
            kit,
        ))
        .child(primary.on_press(save).build(kit))
}
