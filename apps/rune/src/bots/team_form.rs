//! The team form: a new team or the selected team's settings.

use std::collections::HashSet;

use super::create;
use super::state::{self, AgentOptionsState};
use super::team_presets::{self, Pending};
use protocol::bot::{BotChoice, BotInfo, PermissionMode};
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
    pub(crate) lead_runs_workers: bool,
    pub(crate) lead_answers_prompts: bool,
    /// Empty when no worker agent is chosen.
    pub(crate) worker_agent_id: String,
    pub(crate) worker_model: Option<String>,
    pub(crate) worker_effort: Option<String>,
    pub(crate) worker_permission: Option<PermissionMode>,
    pub(crate) pending_member: bool,
    pub(crate) confirm_delete: bool,
    /// The optional Dev, QA, worker and instructions settings on a new team.
    pub(crate) settings_open: bool,
    add_picker: ComboboxState,
    role_pickers: [ComboboxState; 3],
    model_picker: ComboboxState,
    effort_picker: ComboboxState,
}

pub(crate) struct DraftMember {
    pub(crate) bot_id: String,
    pub(crate) name: String,
    pub(crate) role: TextEdit,
    /// This member's own instructions in team chat, prefilled with the
    /// default for its place in the team.
    pub(crate) instructions: TextEdit,
    pub(crate) instructions_open: bool,
}

impl DraftMember {
    fn new(bot_id: String, name: String, role: &str, instructions: &str) -> Self {
        Self {
            bot_id,
            name,
            role: TextEdit::new(role),
            instructions: TextEdit::new(instructions),
            instructions_open: false,
        }
    }

    fn uses_default(&self, lead: bool) -> bool {
        self.instructions.text.trim() == default_member_instructions(lead)
    }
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
            lead_runs_workers: false,
            lead_answers_prompts: false,
            worker_agent_id: String::new(),
            worker_model: None,
            worker_effort: None,
            worker_permission: None,
            pending_member: false,
            confirm_delete: false,
            settings_open: false,
            add_picker: ComboboxState::default(),
            role_pickers: Default::default(),
            model_picker: ComboboxState::default(),
            effort_picker: ComboboxState::default(),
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
                    instructions: String::new(),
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
        let is_lead = |bot_id: &str| lead.as_deref() == Some(bot_id);
        Self {
            existing: Some(preset.clone()),
            name: TextEdit::new(&preset.name),
            members: members
                .into_iter()
                .map(|member| {
                    let text = member
                        .instructions_or_default(is_lead(&member.bot_id))
                        .to_owned();
                    DraftMember::new(member.bot_id, member.name, &member.role, &text)
                })
                .collect(),
            lead,
            dev,
            qa,
            instructions: TextEdit::new(&preset.instructions),
            lead_runs_workers: preset.lead_runs_workers,
            lead_answers_prompts: preset.lead_answers_prompts,
            worker_agent_id: preset.worker_agent_id.clone(),
            worker_model: preset.worker_model.clone(),
            worker_effort: preset.worker_effort.clone(),
            worker_permission: preset.worker_permission,
            pending_member: false,
            confirm_delete: false,
            settings_open: true,
            add_picker: ComboboxState::default(),
            role_pickers: Default::default(),
            model_picker: ComboboxState::default(),
            effort_picker: ComboboxState::default(),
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

    /// The lead can run workers only with a lead and at least one other member.
    fn can_run_workers(&self) -> bool {
        self.lead.is_some() && self.members.len() > 1
    }

    fn changed(&self) -> bool {
        let Some(preset) = &self.existing else {
            return true;
        };
        if self.name.text.trim() != preset.name || self.instructions.text != preset.instructions {
            return true;
        }
        if self.lead_runs_workers != preset.lead_runs_workers
            || self.lead_answers_prompts != preset.lead_answers_prompts
            || self.worker_agent_id != preset.worker_agent_id
            || self.worker_model != preset.worker_model
            || self.worker_effort != preset.worker_effort
            || self.worker_permission != preset.worker_permission
        {
            return true;
        }
        let lead = |bot_id: &str| bot_id == preset.roles.pm.bot_id;
        let known_members: Vec<(&str, &str, &str)> = if preset.members.is_empty() {
            preset
                .roles
                .iter()
                .filter(|(_, role)| !role.bot_id.is_empty())
                .map(|(_, role)| {
                    let id = role.bot_id.as_str();
                    (id, "", default_member_instructions(lead(id)))
                })
                .collect()
        } else {
            preset
                .members
                .iter()
                .map(|member| {
                    let id = member.bot_id.as_str();
                    (
                        id,
                        member.role.as_str(),
                        member.instructions_or_default(lead(id)),
                    )
                })
                .collect()
        };
        let current: Vec<(&str, &str, &str)> = self
            .members
            .iter()
            .map(|member| {
                (
                    member.bot_id.as_str(),
                    member.role.text.as_str(),
                    member.instructions.text.trim(),
                )
            })
            .collect();
        if known_members != current {
            return true;
        }
        self.snapshot(&self.lead).bot_id != preset.roles.pm.bot_id
            || self.snapshot(&self.dev).bot_id != preset.roles.dev.bot_id
            || self.snapshot(&self.qa).bot_id != preset.roles.qa.bot_id
    }

    /// Point the team at a new lead. A member whose instructions are still
    /// the default for its old place gets the default for its new one.
    fn set_lead(&mut self, lead: Option<String>) {
        let old = self.lead.take();
        for member in &mut self.members {
            let was = old.as_deref() == Some(member.bot_id.as_str());
            let is = lead.as_deref() == Some(member.bot_id.as_str());
            if was != is && member.uses_default(was) {
                member.instructions = TextEdit::new(default_member_instructions(is));
            }
        }
        self.lead = lead;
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
        if self
            .members
            .iter()
            .any(|member| member.instructions.text.trim().len() > MEMBER_INSTRUCTIONS_CAP)
        {
            return Some("A member's instructions are over 4096 bytes");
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
    if !preset.worker_agent_id.is_empty() {
        state::request_options(s, &preset.worker_agent_id, false);
    }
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
        form.members.push(DraftMember::new(
            bot.id.clone(),
            bot.name.clone(),
            "",
            DEFAULT_MEMBER_INSTRUCTIONS,
        ));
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
    let first = form.members.is_empty();
    form.members.push(DraftMember::new(
        bot_id.to_owned(),
        name,
        "",
        DEFAULT_MEMBER_INSTRUCTIONS,
    ));
    if first && form.existing.is_none() && form.lead.is_none() {
        form.set_lead(Some(bot_id.to_owned()));
    }
}

fn remove_member(s: &mut State, bot_id: &str) {
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    form.members.retain(|member| member.bot_id != bot_id);
    for role in [&mut form.dev, &mut form.qa] {
        if role.as_deref() == Some(bot_id) {
            *role = None;
        }
    }
    if form.lead.as_deref() == Some(bot_id) {
        form.lead = None;
    }
}

fn reset_instructions(s: &mut State, index: usize) {
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    let lead = form.lead.clone();
    if let Some(member) = form.members.get_mut(index) {
        let is_lead = lead.as_deref() == Some(member.bot_id.as_str());
        member.instructions = TextEdit::new(default_member_instructions(is_lead));
    }
}

fn toggle_instructions(s: &mut State, index: usize) {
    if let Some(member) = s
        .bots
        .teams
        .form
        .as_mut()
        .and_then(|form| form.members.get_mut(index))
    {
        member.instructions_open = !member.instructions_open;
    }
}

pub(crate) fn set_role(s: &mut State, role: TeamRole, bot_id: Option<&str>) {
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    let bot_id = bot_id.map(str::to_owned);
    match role {
        TeamRole::Pm => form.set_lead(bot_id),
        TeamRole::Dev => form.dev = bot_id,
        TeamRole::Qa => form.qa = bot_id,
    }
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
                    instructions: member.instructions.text.trim().to_owned(),
                })
                .collect(),
            instructions: form.instructions.text.clone(),
            lead_runs_workers: form.lead_runs_workers && form.can_run_workers(),
            lead_answers_prompts: form.lead_answers_prompts
                && form.lead_runs_workers
                && form.can_run_workers(),
            worker_agent_id: form.worker_agent_id.clone(),
            worker_model: form.worker_model.clone(),
            worker_effort: form.worker_effort.clone(),
            worker_permission: form.worker_permission,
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

fn toggle_lead_runs_workers(s: &mut State) {
    let first = s
        .editor
        .acp
        .agents
        .iter()
        .find(|agent| agent.enabled)
        .map(|agent| agent.id.clone());
    let mut probe = None;
    if let Some(form) = &mut s.bots.teams.form {
        form.lead_runs_workers = !form.lead_runs_workers;
        if !form.lead_runs_workers {
            form.lead_answers_prompts = false;
        } else if form.worker_agent_id.is_empty()
            && let Some(id) = first
        {
            form.worker_agent_id = id.clone();
            form.worker_permission = Some(PermissionMode::FullAccess);
            probe = Some(id);
        }
    }
    if let Some(id) = probe {
        state::request_options(s, &id, false);
    }
}

fn set_worker_agent(s: &mut State, agent_id: &str) {
    if let Some(form) = &mut s.bots.teams.form
        && form.worker_agent_id != agent_id
    {
        form.worker_agent_id = agent_id.to_owned();
        form.worker_model = None;
        form.worker_effort = None;
    }
    state::request_options(s, agent_id, false);
}

fn toggle_lead_answers_prompts(s: &mut State) {
    if let Some(form) = &mut s.bots.teams.form {
        form.lead_answers_prompts = !form.lead_answers_prompts;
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
        title_row = title_row.child(
            row()
                .gap(8.0)
                .child(starter_button(s, kit))
                .child(busy_button(
                    Button::new("Import team file")
                        .variant(ButtonVariant::Outline)
                        .icon(&theme::FILE_UP)
                        .on_press_tx(team_presets::pick_import),
                    s.bots.teams.presets.busy(),
                    kit,
                )),
        );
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
    let full_settings = form.existing.is_some() || form.settings_open;
    content = content.child(section(
        "Roles",
        ink,
        roles_view(s, ink, form, layer, full_settings),
    ));
    if !full_settings {
        content = content.child(
            row().w_full().child(
                Button::new("Team settings (optional)")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| {
                        if let Some(form) = &mut s.bots.teams.form {
                            form.settings_open = true;
                        }
                    })
                    .build(kit),
            ),
        );
    } else {
        content = content.child(section("Lead", ink, lead_view(kit, form)));
        content = content.child(section(
            "Worker defaults",
            ink,
            worker_view(s, ink, form, layer),
        ));
        content = content.child(section(
            "Team instructions",
            ink,
            instructions_view(s, ink, form),
        ));
    }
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

fn lead_view(kit: &rune_kit::Kit, form: &TeamDraft) -> El {
    let can_run = form.can_run_workers();
    col()
        .w_full()
        .gap(16.0)
        .child(
            rune_kit::Switch::new(form.lead_runs_workers && can_run)
                .label("Lead can run workers")
                .description("The lead can start and direct workers from this team.")
                .disabled(!can_run)
                .on_toggle(toggle_lead_runs_workers)
                .build(kit),
        )
        .child(
            rune_kit::Switch::new(form.lead_answers_prompts && form.lead_runs_workers)
                .label("Lead can answer worker permission prompts")
                .description(
                    "The lead's model will approve commands on this computer. Your own card still shows and the first answer wins.",
                )
                .disabled(!form.lead_runs_workers)
                .on_toggle(toggle_lead_answers_prompts)
                .build(kit),
        )
}

fn worker_view(s: &State, ink: &Ink, form: &TeamDraft, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let agents: Vec<(String, String, bool)> = s
        .editor
        .acp
        .agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| (agent.id.clone(), agent.label.clone(), agent.available))
        .collect();
    let agent_choices = if agents.is_empty() {
        theme::txt("No ACP agent is enabled in Settings.", T12, ink.muted)
    } else {
        let mut choices = row().w_full().gap(6.0).flex_wrap();
        for (id, label, available) in agents {
            let active = form.worker_agent_id == id;
            let (glyph, _) = theme::agent_glyph(Some(&id), ink);
            let mut button = theme::btn_sm(
                &format!("{label}{}", if available { "" } else { " (missing)" }),
                Some((glyph, 14.0)),
                true,
                ink,
            );
            if active {
                button = button.fill(ink.accent.alpha(0.18)).border(1.0, ink.accent);
            }
            choices = choices.child(button.on_press(move |s: &mut State| {
                set_worker_agent(s, &id);
            }));
        }
        choices
    };
    let mut body = col().w_full().gap(14.0).child(field(
        "Agent",
        "The ACP agent the team's workers run on.",
        agent_choices,
        ink,
    ));
    let options = s.bots.options.get(&form.worker_agent_id);
    match options {
        Some(AgentOptionsState::Loading) => {
            body = body.child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(theme::working_spinner(12.0, ink, kit))
                    .child(theme::txt("Loading models…", T12, ink.muted)),
            );
        }
        Some(AgentOptionsState::Failed(options)) => {
            let agent_id = form.worker_agent_id.clone();
            let mut failed = col().gap(6.0);
            if let Some(error) = &options.error {
                failed = failed.child(theme::txt(error, T12, ink.danger));
            }
            if let Some(hint) = &options.hint {
                failed = failed.child(theme::txt(hint, T12, ink.muted));
            }
            body = body.child(
                failed.child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut State| state::request_options(s, &agent_id, true))
                        .build(kit),
                ),
            );
        }
        Some(AgentOptionsState::Ready(options)) => {
            if !options.models.is_empty() {
                body = body.child(field(
                    "Model",
                    "Agent default uses whatever model the agent picks.",
                    worker_option_select(
                        s,
                        form,
                        false,
                        &options.models,
                        options.current_model.as_deref(),
                        layer,
                    ),
                    ink,
                ));
            }
            if !options.efforts.is_empty() {
                body = body.child(field(
                    "Effort",
                    "How hard the model thinks before it answers.",
                    worker_option_select(
                        s,
                        form,
                        true,
                        &options.efforts,
                        options.current_effort.as_deref(),
                        layer,
                    ),
                    ink,
                ));
            }
        }
        None => {}
    }
    body = body.child(match options.and_then(AgentOptionsState::options) {
        Some(options) => field(
            "Permission mode",
            "What workers may do without asking you.",
            create::permission_row(
                form.worker_permission,
                &options.permission_modes,
                ink,
                |s: &mut State, mode| {
                    if let Some(form) = &mut s.bots.teams.form {
                        form.worker_permission = Some(mode);
                    }
                },
            ),
            ink,
        ),
        None => theme::txt(
            "The permission modes load with the agent's options.",
            T12,
            ink.muted,
        ),
    });
    body.child(create::acts_as_you(ink))
}

fn worker_option_select(
    s: &State,
    form: &TeamDraft,
    effort: bool,
    choices: &[BotChoice],
    default: Option<&str>,
    layer: &mut Vec<El>,
) -> El {
    let name = |value: &str| {
        choices
            .iter()
            .find(|choice| choice.value == value)
            .map(|choice| choice.name.as_str())
    };
    let default_name = default.and_then(name).map_or_else(
        || "Agent default".to_owned(),
        |name| format!("Agent default ({name})"),
    );
    let mut options = vec![ComboboxOption::new("", &default_name)];
    options.extend(choices.iter().map(|choice| {
        let mut option = ComboboxOption::new(&choice.value, &choice.name);
        option.detail = choice.description.clone().unwrap_or_default();
        option
    }));
    let (key, label, picker, current) = if effort {
        (
            "team-worker-effort",
            "Effort",
            &form.effort_picker,
            form.worker_effort.as_deref(),
        )
    } else {
        (
            "team-worker-model",
            "Model",
            &form.model_picker,
            form.worker_model.as_deref(),
        )
    };
    let help = current
        .map(|value| name(value).unwrap_or(value))
        .unwrap_or(&default_name);
    Combobox::new(key, picker, &options, move |s: &mut State| {
        let form = s.bots.teams.form.as_mut().unwrap();
        if effort {
            &mut form.effort_picker
        } else {
            &mut form.model_picker
        }
    })
    .current(Some(current.unwrap_or("")))
    .placeholder(current.unwrap_or(&default_name))
    .label(label)
    .help(help)
    .search_placeholder(if effort {
        "Search effort levels"
    } else {
        "Search models"
    })
    .width(360.0)
    .popover_width(crate::picker::list_width(360.0))
    .on_choose(move |s: &mut State, id: &str, _: &mut Tx| {
        if let Some(form) = &mut s.bots.teams.form {
            let value = (!id.is_empty()).then(|| id.to_owned());
            if effort {
                form.worker_effort = value;
            } else {
                form.worker_model = value;
            }
        }
    })
    .build(&s.editor.kit, layer)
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
        let head = row()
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
            );
        members = members.child(
            col()
                .w_full()
                .gap(6.0)
                .child(head)
                .child(member_instructions_view(s, ink, form, index, member)),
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
                .placeholder("Choose a bot")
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

/// A member's own instructions behind a disclosure, with a way back to the
/// default for its place in the team.
fn member_instructions_view(
    s: &State,
    ink: &Ink,
    form: &TeamDraft,
    index: usize,
    member: &DraftMember,
) -> El {
    let kit = &s.editor.kit;
    let lead = form.lead.as_deref() == Some(member.bot_id.as_str());
    let default = member.uses_default(lead);
    let label = match (member.instructions_open, default) {
        (true, _) => "Hide instructions",
        (false, true) => "Instructions (default)",
        (false, false) => "Instructions (edited)",
    };
    let toggle = Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .on_press(move |s: &mut State| toggle_instructions(s, index))
        .build(kit);
    let mut body = col().w_full().gap(6.0).pl(30.0).child(row().child(toggle));
    if !member.instructions_open {
        return body;
    }
    let count = member.instructions.text.trim().len();
    let over = count > MEMBER_INSTRUCTIONS_CAP;
    body = body
        .child(
            TextArea::new(&member.instructions)
                .placeholder("How this member replies in team chat")
                .width(None)
                .auto_grow(3, 12)
                .invalid(over)
                .on_edit(move |s: &mut State| {
                    &mut s.bots.teams.form.as_mut().unwrap().members[index].instructions
                })
                .build(kit),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    theme::txt(
                        if lead {
                            "Only this member sees these. The team list, the thread and the lead's worker commands are added for it."
                        } else {
                            "Only this member sees these. The team list and the thread are added for it."
                        },
                        T11,
                        ink.muted,
                    )
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(theme::txt(
                    &format!("{count}/{MEMBER_INSTRUCTIONS_CAP}"),
                    T11,
                    if over { ink.danger } else { ink.muted },
                ))
                .child(
                    Button::new("Reset to default")
                        .variant(ButtonVariant::Outline)
                        .disabled(default)
                        .on_press(move |s: &mut State| reset_instructions(s, index))
                        .build(kit),
                ),
        );
    body
}

fn roles_view(s: &State, ink: &Ink, form: &TeamDraft, layer: &mut Vec<El>, full: bool) -> El {
    let kit = &s.editor.kit;
    let mut choices = vec![ComboboxOption::new("", "None")];
    choices.extend(
        form.members
            .iter()
            .map(|member| ComboboxOption::new(&member.bot_id, &member.name)),
    );
    let mut body = col().w_full().gap(12.0);
    for (index, (role, label)) in ROLES.into_iter().enumerate() {
        if !full && role != TeamRole::Pm {
            continue;
        }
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
    // Dev and QA are only shown here once Team settings is open, so the short
    // form says where they are instead of naming fields that aren't on screen.
    let help = if full {
        "The lead answers messages that mention no one. Dev and QA are needed for code tasks."
    } else {
        "The lead answers messages that mention no one. Set Dev and QA for code tasks under \
         Team settings."
    };
    body.child(theme::txt(help, T11, ink.muted))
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

/// Use starter team, unavailable until some agent is enabled so its bots
/// never land on an agent the owner turned off.
fn starter_button(s: &State, kit: &rune_kit::Kit) -> El {
    let button = Button::new("Use starter team")
        .variant(ButtonVariant::Outline)
        .on_press(team_presets::use_starter);
    if team_presets::starter_agent(&s.editor.acp.agents).is_none() {
        return button
            .disabled(true)
            .help(team_presets::NO_STARTER_AGENT)
            .build(kit);
    }
    busy_button(
        button.help("A lead who also acts as PM, a developer and QA, ready to edit"),
        s.bots.teams.presets.busy(),
        kit,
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
