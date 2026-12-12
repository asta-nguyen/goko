//! The team list and native team-file transfer. Only confirmation writes to the daemon.

use super::create;
use super::state::{self, AgentOptionsState, PendingKind};
use super::team_form;
use super::team_runs::{self, button};
use app_core::error::BridgeError;
use protocol::bot::{BotChoice, PermissionMode};
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::file_dialog::FileDialogOptions;
use rune::{El, Tx, col, row};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, TextArea, TextInput,
};
use serde::Deserialize;
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use crate::State;
use crate::settings::field;
use crate::theme::{self, Ink, T11, T11M, T12, T12M, T14M};

const MAX_FILE: u64 = 64 * 1024;
const ROLES: [(TeamRole, &str); 3] = [
    (TeamRole::Pm, "PM"),
    (TeamRole::Dev, "Dev"),
    (TeamRole::Qa, "QA"),
];

#[derive(Clone, Debug)]
pub enum Pending {
    List(Option<i64>),
    Saved,
    Removed(String),
    Export,
    Preview,
    /// The built-in starter team's review.
    Starter,
    Imported,
}

#[derive(Default)]
pub(super) struct PresetsState {
    rows: Vec<PresetRow>,
    next: Option<i64>,
    import: Option<ImportForm>,
    export: Option<Export>,
    busy: bool,
    loading: bool,
    loaded: bool,
    notice: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct PresetRow {
    pub preset: TeamPreset,
    #[serde(default)]
    pub missing: Vec<TeamRole>,
}

#[derive(Deserialize)]
struct PresetPage {
    #[serde(default)]
    presets: Vec<PresetRow>,
    #[serde(default)]
    next: Option<i64>,
}

impl PresetsState {
    pub(super) fn rows(&self) -> &[PresetRow] {
        &self.rows
    }

    pub(super) fn next(&self) -> Option<i64> {
        self.next
    }

    pub(super) fn find(&self, id: &str) -> Option<&PresetRow> {
        self.rows.iter().find(|row| row.preset.id == id)
    }

    /// Show a saved team at once; the next list reply replaces the row.
    pub(super) fn put(&mut self, preset: &TeamPreset) {
        let row = PresetRow {
            preset: preset.clone(),
            missing: Vec::new(),
        };
        if let Some(known) = self.rows.iter_mut().find(|row| row.preset.id == preset.id) {
            if known.preset.revision <= preset.revision {
                *known = row;
            }
        } else {
            self.rows.insert(0, row);
        }
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.rows.retain(|row| row.preset.id != id);
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(super) fn busy(&self) -> bool {
        self.busy
    }
}

#[derive(Deserialize)]
struct ImportPreview {
    team: PortableTeam,
    modes: TeamRoles<PermissionMode>,
}

struct ImportForm {
    team: PortableTeam,
    modes: TeamRoles<PermissionMode>,
    name: TextEdit,
    names: [TextEdit; 3],
    /// `None` is the agent's default, which the pickers name once loaded.
    models: [Option<String>; 3],
    efforts: [Option<String>; 3],
    agents: [ComboboxState; 3],
    model_pickers: [ComboboxState; 3],
    effort_pickers: [ComboboxState; 3],
    /// Which members show their purpose and guidance.
    details: [bool; 3],
    /// Each member's own instructions in team chat, prefilled with the default
    /// for its slot, and which members show them.
    instructions: [TextEdit; 3],
    instructions_open: [bool; 3],
    submission: Option<(String, PortableTeam)>,
    /// The built-in starter team: its bots get Full access like a new bot.
    starter: bool,
}

#[derive(Deserialize)]
struct Export {
    name: String,
    text: String,
    omitted_launch: bool,
    #[serde(default)]
    omitted_team_fields: bool,
}

fn request(s: &mut State, kind: Pending, build: impl Fn(u64) -> Request + Send + 'static) {
    state::call(
        s,
        PendingKind::Teams(team_runs::Pending::Preset(kind)),
        build,
    );
}

pub(crate) fn load(s: &mut State, before: Option<i64>) {
    if before.is_none() {
        s.bots.teams.presets.loading = true;
    }
    request(s, Pending::List(before), move |id| {
        Request::BotTeamPresetList { id, before }
    });
}

/// Load the team list once per connection or Bots visit.
pub(super) fn ensure_loaded(s: &mut State) {
    let panel = &s.bots.teams.presets;
    if s.view != crate::View::Bots
        || !s.data.connected
        || !s.daemon.supports_teams()
        || panel.loaded
        || panel.loading
    {
        return;
    }
    load(s, None);
}

pub(super) fn refresh(s: &mut State) {
    if s.data.connected && s.daemon.supports_teams() {
        load(s, None);
    }
}

pub(super) fn act(s: &mut State, kind: Pending, action: TeamPresetAction) {
    if s.bots.teams.presets.busy {
        return;
    }
    s.bots.teams.presets.busy = true;
    s.bots.teams.error = None;
    request(s, kind, move |id| Request::BotTeamPresetAct {
        id,
        action: Box::new(action.clone()),
    });
}

fn read_file(path: &Path) -> std::io::Result<String> {
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::Error::other("Choose a regular JSON file."));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(std::io::Error::other("The team file exceeds 64 KiB."));
    }
    String::from_utf8(bytes).map_err(std::io::Error::other)
}

pub(super) fn pick_import(_s: &mut State, tx: &mut Tx) {
    tx.open_file(
        FileDialogOptions {
            title: "Import a team file".into(),
            ..Default::default()
        }
        .filter("Team file", &["json"]),
        |s: &mut State, result, _| match result {
            Ok(Some(path)) => match read_file(&path) {
                Ok(text) => act(
                    s,
                    Pending::Preview,
                    TeamPresetAction::PreviewImport {
                        text,
                        starter: false,
                    },
                ),
                Err(error) => s.bots.teams.error = Some(error.to_string()),
            },
            Ok(None) => {}
            Err(error) => s.bots.teams.error = Some(error.to_string()),
        },
    );
}

/// The agent every starter bot starts on: the one a new bot would get, or
/// none while no agent is enabled.
pub(super) fn starter_agent(agents: &[app_core::acp::AcpAgent]) -> Option<String> {
    state::default_agent(agents)
}

/// Why Use starter team cannot run yet.
pub(super) const NO_STARTER_AGENT: &str = "Enable an agent in Settings → ACP agents first";

/// Review the built-in Lead/PM, Dev and QA team before any bot is created.
pub(super) fn use_starter(s: &mut State) {
    let Some(agent) = starter_agent(&s.editor.acp.agents) else {
        s.bots.teams.error = Some(format!("{NO_STARTER_AGENT}."));
        return;
    };
    let team = starter_team(&agent);
    match serde_json::to_string(&team) {
        Ok(text) => act(
            s,
            Pending::Starter,
            TeamPresetAction::PreviewImport {
                text,
                starter: true,
            },
        ),
        Err(error) => s.bots.teams.error = Some(error.to_string()),
    }
}

fn save_export(s: &mut State, tx: &mut Tx) {
    let Some(export) = &s.bots.teams.presets.export else {
        return;
    };
    let text = export.text.clone();
    let clean: String = export
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    tx.save_file(
        FileDialogOptions {
            title: "Export team file".into(),
            file_name: Some(format!("{}.goko-team.json", clean.trim_matches('-'))),
            ..Default::default()
        }
        .filter("Team file", &["json"]),
        move |s: &mut State, result, _| match result {
            Ok(Some(path)) => match write_new(&path, text.as_bytes()) {
                Ok(()) => {
                    s.bots.teams.presets.export = None;
                    s.bots.teams.presets.notice = Some("Team file saved.".into());
                }
                Err(error) => {
                    s.bots.teams.error = Some(format!("Could not save a new file: {error}"))
                }
            },
            Ok(None) => {}
            Err(error) => s.bots.teams.error = Some(error.to_string()),
        },
    );
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    let mut file = app_core::platform::open_private(&mut options, path)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn initialize_import(preview: ImportPreview, starter: bool) -> ImportForm {
    let team = preview.team;
    let names = ROLES.map(|(role, _)| TextEdit::new(&team.roles.get(role).name));
    let models = ROLES.map(|(role, _)| team.roles.get(role).model.clone());
    let efforts = ROLES.map(|(role, _)| team.roles.get(role).effort.clone());
    let instructions = ROLES.map(|(role, _)| {
        let text = team.roles.get(role).instructions.trim();
        TextEdit::new(if text.is_empty() {
            default_member_instructions(role == TeamRole::Pm)
        } else {
            text
        })
    });
    ImportForm {
        name: TextEdit::new(&team.name),
        team,
        modes: preview.modes,
        names,
        models,
        efforts,
        agents: Default::default(),
        model_pickers: Default::default(),
        effort_pickers: Default::default(),
        details: [false; 3],
        instructions,
        instructions_open: [false; 3],
        submission: None,
        starter,
    }
}

fn confirm_import(s: &mut State) {
    let Some(form) = s.bots.teams.presets.import.as_mut() else {
        return;
    };
    let mut team = form.team.clone();
    team.name = form.name.text.trim().into();
    for (index, role) in [&mut team.roles.pm, &mut team.roles.dev, &mut team.roles.qa]
        .into_iter()
        .enumerate()
    {
        role.name = form.names[index].text.trim().into();
        role.model = form.models[index].clone();
        role.effort = form.efforts[index].clone();
        let text = form.instructions[index].text.trim();
        role.instructions = if text == default_member_instructions(index == 0) {
            String::new()
        } else {
            text.to_owned()
        };
    }
    let key = form
        .submission
        .as_ref()
        .filter(|(_, previous)| previous == &team)
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), |(id, _)| id.clone());
    form.submission = Some((key.clone(), team.clone()));
    let starter = form.starter;
    act(
        s,
        Pending::Imported,
        TeamPresetAction::ConfirmImport {
            request_id: key,
            team: Box::new(team),
            starter,
        },
    );
}

/// Load the models and effort levels of every agent the review shows.
fn request_import_options(s: &mut State) {
    let Some(form) = &s.bots.teams.presets.import else {
        return;
    };
    let mut agents: Vec<String> = form
        .team
        .roles
        .iter()
        .map(|(_, role)| role.agent_id.clone())
        .collect();
    agents.dedup();
    for agent in agents {
        state::request_options(s, &agent, false);
    }
}

fn choose_agent(s: &mut State, role: TeamRole, index: usize, id: &str) {
    let Some(form) = s.bots.teams.presets.import.as_mut() else {
        return;
    };
    let chosen = match role {
        TeamRole::Pm => &mut form.team.roles.pm,
        TeamRole::Dev => &mut form.team.roles.dev,
        TeamRole::Qa => &mut form.team.roles.qa,
    };
    if chosen.agent_id == id {
        return;
    }
    chosen.agent_id = id.into();
    form.models[index] = None;
    form.efforts[index] = None;
    form.model_pickers[index].close();
    form.effort_pickers[index].close();
    state::request_options(s, id, false);
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    if matches!(kind, Pending::List(_)) {
        s.bots.teams.presets.loading = false;
    } else {
        s.bots.teams.presets.busy = false;
    }
    let value = match response {
        Ok(value) => value,
        Err(error) => {
            if matches!(kind, Pending::List(_)) {
                s.bots.teams.presets.loaded = true;
            }
            s.bots.teams.error = Some(error.message);
            return;
        }
    };
    let opens_review = matches!(kind, Pending::Preview | Pending::Starter);
    let panel = &mut s.bots.teams.presets;
    let valid = match kind {
        Pending::List(before) => serde_json::from_value::<PresetPage>(value).map(|page| {
            if before.is_none() {
                panel.rows.clear();
            }
            for row in page.presets {
                if let Some(known) = panel.rows.iter_mut().find(|p| p.preset.id == row.preset.id) {
                    if known.preset.revision <= row.preset.revision {
                        *known = row;
                    }
                } else {
                    panel.rows.push(row);
                }
            }
            panel.next = page.next;
            panel.loaded = true;
        }),
        Pending::Preview | Pending::Starter => {
            let starter = matches!(kind, Pending::Starter);
            serde_json::from_value::<ImportPreview>(value)
                .map(|preview| panel.import = Some(initialize_import(preview, starter)))
        }
        Pending::Export => {
            serde_json::from_value::<Export>(value).map(|export| panel.export = Some(export))
        }
        Pending::Saved => match serde_json::from_value::<TeamPreset>(value) {
            Ok(preset) => {
                let created = s
                    .bots
                    .teams
                    .form
                    .as_ref()
                    .is_some_and(|form| form.existing.is_none());
                team_form::on_saved(s, &preset);
                s.bots.teams.presets.notice = Some(
                    if created {
                        "Team created."
                    } else {
                        "Team saved."
                    }
                    .into(),
                );
                load(s, None);
                Ok(())
            }
            Err(error) => Err(error),
        },
        Pending::Removed(id) => {
            team_form::on_removed(s, &id);
            load(s, None);
            Ok(())
        }
        Pending::Imported => match serde_json::from_value::<TeamPreset>(value) {
            Ok(preset) => {
                panel.import = None;
                panel.notice = Some("Team created.".into());
                team_form::on_saved(s, &preset);
                state::request_list(s);
                load(s, None);
                Ok(())
            }
            Err(error) => Err(error),
        },
    };
    if let Err(error) = valid {
        s.bots.teams.error = Some(format!("Invalid team response: {error}"));
    } else if opens_review {
        request_import_options(s);
    }
}

/// The import review and export review replace the team page while open.
pub(super) fn overlay(s: &State, ink: &Ink, layer: &mut Vec<El>) -> Option<El> {
    let panel = &s.bots.teams.presets;
    if let Some(import) = &panel.import {
        return Some(import_view(s, ink, import, layer));
    }
    if let Some(export) = &panel.export {
        return Some(export_view(s, ink, export));
    }
    None
}

fn export_view(s: &State, ink: &Ink, export: &Export) -> El {
    let mut page = col()
        .gap(8.0)
        .child(theme::txt("Review the exported file", T14M, ink.text))
        .child(
            theme::txt(
                "Check purpose and guidance for private text before sharing.",
                T12,
                ink.warning,
            )
            .wrap(),
        );
    if export.omitted_team_fields {
        page = page.child(
            theme::txt(
                "Extra members, member roles and team instructions are not included in the file.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    if export.omitted_launch {
        page = page.child(
            theme::txt(
                "Local launch overrides and extra arguments are not included.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    page.child(theme::txt(&export.text, T11, ink.text).wrap_anywhere())
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Save team file")
                        .icon(&theme::FILE_DOWN)
                        .variant(ButtonVariant::Submit)
                        .on_press_tx(save_export)
                        .build(&s.editor.kit),
                )
                .child(button(s, "Cancel", |s| s.bots.teams.presets.export = None)),
        )
}

/// A member's role in words, from the slot's default member role.
fn role_title(role: TeamRole) -> &'static str {
    let text = role.default_member_role();
    text.split_once(':').map_or(text, |(title, _)| title)
}

fn import_view(s: &State, ink: &Ink, import: &ImportForm, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let (title, note) = if import.starter {
        (
            "Review starter team",
            "Three new bots: a lead who also acts as PM, a developer and QA. Change names, agents and models here; everything stays editable after you create the team. No agent starts until you post in a thread.",
        )
    } else {
        (
            "Review imported team",
            "This creates three new bots. Review the text and local provider choices. Setup is not checked; no agent will start.",
        )
    };
    let mut content = col()
        .w_full()
        .max_w(640.0)
        .gap(20.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(theme::txt(title, T14M, ink.text))
                .child(theme::txt(note, T12, ink.muted).wrap()),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(theme::txt("Team name", T12M, ink.text))
                .child(
                    TextInput::new(&import.name)
                        .placeholder("Team name")
                        .width(None)
                        .on_edit(|s: &mut State| {
                            &mut s.bots.teams.presets.import.as_mut().unwrap().name
                        })
                        .build(kit)
                        .key("import-team-name"),
                ),
        );
    for (index, (role, _)) in ROLES.into_iter().enumerate() {
        content = content.child(member_card(s, ink, import, role, index, layer));
    }
    let busy = s.bots.teams.presets.busy;
    let too_long = import
        .instructions
        .iter()
        .any(|edit| edit.text.trim().len() > MEMBER_INSTRUCTIONS_CAP);
    let mut create = Button::new("Create team")
        .variant(ButtonVariant::Submit)
        .disabled(busy || too_long)
        .on_press(confirm_import);
    if too_long {
        create = create.help("A member's instructions are over 4096 bytes");
    }
    let mut cancel = Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .disabled(busy)
        .on_press(|s: &mut State| s.bots.teams.presets.import = None);
    if busy {
        let help = "Wait for the current change to finish";
        create = create.help(help);
        cancel = cancel.help(help);
    }
    content.child(
        row()
            .gap(8.0)
            .child(create.build(kit))
            .child(cancel.build(kit)),
    )
}

/// One member as a card: who it is, its agent, model and effort, and its
/// purpose and guidance behind a disclosure.
fn member_card(
    s: &State,
    ink: &Ink,
    import: &ImportForm,
    role: TeamRole,
    index: usize,
    layer: &mut Vec<El>,
) -> El {
    let kit = &s.editor.kit;
    let bot = import.team.roles.get(role);
    let read_only = !import.starter && matches!(role, TeamRole::Pm | TeamRole::Qa);
    // A starter's modes come from the daemon, so an older daemon that gives
    // the team file's safe modes is shown truthfully.
    let mode = if import.starter || import.submission.is_some() {
        *import.modes.get(role)
    } else if read_only {
        PermissionMode::ReadOnly
    } else if bot.agent_id == "devin" {
        PermissionMode::AcceptEdits
    } else {
        PermissionMode::Ask
    };
    let (mode_label, _) = create::mode_text(mode);
    let tone = if mode == PermissionMode::FullAccess {
        ink.danger
    } else {
        ink.muted
    };
    let (glyph, glyph_color) = theme::agent_glyph(Some(&bot.agent_id), ink);
    let name = import.names[index].text.trim();
    let header = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(theme::ic(glyph, 18.0, glyph_color))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    theme::txt(
                        if name.is_empty() { "Unnamed" } else { name },
                        T14M,
                        ink.text,
                    )
                    .truncate(),
                )
                .child(theme::txt(role_title(role), T12, ink.muted)),
        )
        .child(
            theme::txt(mode_label, T11M, tone)
                .px(8.0)
                .py(2.0)
                .radius(999.0)
                .border(1.0, tone.alpha(0.5)),
        );

    let agents = [
        ("devin", "Devin"),
        ("claude", "Claude"),
        ("opencode", "OpenCode"),
        ("gemini", "Gemini"),
        ("codex", "Codex"),
    ];
    let choices: Vec<ComboboxOption> = agents
        .iter()
        .filter(|(id, _)| !read_only || *id != "codex")
        .map(|(id, label)| {
            let missing = s
                .editor
                .acp
                .agents
                .iter()
                .find(|agent| agent.id == *id)
                .is_some_and(|agent| !agent.available);
            let mut option = ComboboxOption::new(*id, *label);
            if missing {
                option.detail = "Not installed".into();
            }
            option
        })
        .collect();
    let mut body = col()
        .w_full()
        .gap(14.0)
        .child(header)
        .child(field(
            "Bot name",
            "Shown in the sidebar and the team chat.",
            TextInput::new(&import.names[index])
                .placeholder("Bot name")
                .width(None)
                .on_edit(move |s: &mut State| {
                    &mut s.bots.teams.presets.import.as_mut().unwrap().names[index]
                })
                .build(kit)
                .key(format!("import-role-name-{index}")),
            ink,
        ))
        .child(field(
            "Agent",
            "The local agent this bot runs on.",
            Combobox::new(
                format!("import-role-agent-{index}"),
                &import.agents[index],
                &choices,
                move |s: &mut State| {
                    &mut s.bots.teams.presets.import.as_mut().unwrap().agents[index]
                },
            )
            .label("Agent")
            .current(Some(&bot.agent_id))
            .width(360.0)
            .on_choose(move |s: &mut State, id: &str, _: &mut Tx| {
                choose_agent(s, role, index, id);
            })
            .build(kit, layer),
            ink,
        ));
    body = match s.bots.options.get(&bot.agent_id) {
        Some(AgentOptionsState::Loading) => body.child(
            row()
                .gap(8.0)
                .items_center()
                .child(theme::working_spinner(12.0, ink, kit))
                .child(theme::txt("Loading models…", T12, ink.muted)),
        ),
        Some(AgentOptionsState::Failed(options)) => {
            let agent_id = bot.agent_id.clone();
            let mut failed = col().gap(6.0);
            if let Some(error) = &options.error {
                failed = failed.child(theme::txt(error, T12, ink.danger).wrap());
            }
            if let Some(hint) = &options.hint {
                failed = failed.child(theme::txt(hint, T12, ink.muted).wrap());
            }
            body.child(
                failed.child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut State| state::request_options(s, &agent_id, true))
                        .build(kit),
                ),
            )
        }
        Some(AgentOptionsState::Ready(options)) => {
            if options.models.is_empty() {
                body = body.child(theme::txt(
                    "This agent does not report its models, so it uses its default.",
                    T12,
                    ink.muted,
                ));
            } else {
                body = body.child(field(
                    "Model",
                    "Agent default uses whatever model the agent picks.",
                    option_select(
                        s,
                        import,
                        index,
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
                    option_select(
                        s,
                        import,
                        index,
                        true,
                        &options.efforts,
                        options.current_effort.as_deref(),
                        layer,
                    ),
                    ink,
                ));
            }
            body
        }
        None => body.child(
            theme::txt(
                "Enable this agent in Settings to choose its model; it uses its default until then.",
                T12,
                ink.muted,
            )
            .wrap(),
        ),
    };
    body = body.child(instructions_disclosure(s, ink, import, role, index));
    let open = import.details[index];
    let toggle = Button::new(if open {
        "Hide purpose and guidance"
    } else {
        "Show purpose and guidance"
    })
    .variant(ButtonVariant::Ghost)
    .on_press(move |s: &mut State| {
        if let Some(form) = s.bots.teams.presets.import.as_mut() {
            form.details[index] = !form.details[index];
        }
    })
    .build(kit);
    body = body.child(row().child(toggle));
    if open {
        let block = |label: &str, text: &str| {
            col()
                .w_full()
                .gap(4.0)
                .child(theme::txt(label, T12M, ink.text))
                .child(
                    theme::txt(if text.is_empty() { "None" } else { text }, T12, ink.muted).wrap(),
                )
        };
        body = body.child(
            col()
                .w_full()
                .gap(12.0)
                .child(block("Purpose", &bot.purpose))
                .child(block("Guidance", &bot.guidance)),
        );
    }
    body.w_full()
        .padding(16.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .key(format!("import-member-{index}"))
}

/// A member's own team chat instructions, collapsed until opened, with a way
/// back to the slot's default.
fn instructions_disclosure(
    s: &State,
    ink: &Ink,
    import: &ImportForm,
    role: TeamRole,
    index: usize,
) -> El {
    let kit = &s.editor.kit;
    let edit = &import.instructions[index];
    let default = default_member_instructions(role == TeamRole::Pm);
    let unchanged = edit.text.trim() == default;
    let open = import.instructions_open[index];
    let label = match (open, unchanged) {
        (true, _) => "Hide instructions",
        (false, true) => "Instructions (default)",
        (false, false) => "Instructions (edited)",
    };
    let toggle = Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut State| {
            if let Some(form) = s.bots.teams.presets.import.as_mut() {
                form.instructions_open[index] = !form.instructions_open[index];
            }
        })
        .build(kit);
    let body = col().w_full().gap(6.0).child(row().child(toggle));
    if !open {
        return body;
    }
    let count = edit.text.trim().len();
    let over = count > MEMBER_INSTRUCTIONS_CAP;
    body.child(
        TextArea::new(edit)
            .placeholder("How this member replies in team chat")
            .width(None)
            .auto_grow(3, 12)
            .invalid(over)
            .on_edit(move |s: &mut State| {
                &mut s.bots.teams.presets.import.as_mut().unwrap().instructions[index]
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
                    "Only this member sees these in team chat. You can change them later in the team settings.",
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
                    .disabled(unchanged)
                    .on_press(move |s: &mut State| {
                        if let Some(form) = s.bots.teams.presets.import.as_mut() {
                            form.instructions[index] = TextEdit::new(default);
                        }
                    })
                    .build(kit),
            ),
    )
}

/// Test hook: pick a member's model as its picker would.
#[cfg(test)]
pub(crate) fn use_starter_for_test(s: &mut State) {
    use_starter(s);
}

#[cfg(test)]
pub(crate) fn set_import_instructions(s: &mut State, index: usize, text: &str) {
    if let Some(form) = s.bots.teams.presets.import.as_mut() {
        form.instructions[index] = TextEdit::new(text);
    }
}

#[cfg(test)]
pub(crate) fn choose_import_model(s: &mut State, index: usize, model: &str) {
    if let Some(form) = s.bots.teams.presets.import.as_mut() {
        form.models[index] = Some(model.to_owned());
    }
}

fn option_select(
    s: &State,
    import: &ImportForm,
    index: usize,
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
            format!("import-role-effort-{index}"),
            "Effort",
            &import.effort_pickers[index],
            import.efforts[index].as_deref(),
        )
    } else {
        (
            format!("import-role-model-{index}"),
            "Model",
            &import.model_pickers[index],
            import.models[index].as_deref(),
        )
    };
    let help = current
        .map(|value| name(value).unwrap_or(value))
        .unwrap_or(&default_name);
    Combobox::new(key, picker, &options, move |s: &mut State| {
        let form = s.bots.teams.presets.import.as_mut().unwrap();
        if effort {
            &mut form.effort_pickers[index]
        } else {
            &mut form.model_pickers[index]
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
        if let Some(form) = s.bots.teams.presets.import.as_mut() {
            let value = (!id.is_empty()).then(|| id.to_owned());
            if effort {
                form.efforts[index] = value;
            } else {
                form.models[index] = value;
            }
        }
    })
    .build(&s.editor.kit, layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_export_never_overwrites_an_existing_file() {
        let dir = app_core::test_support::TempDir::new("team-export");
        let file = dir.path().join("team.goko-team.json");
        write_new(&file, b"first").unwrap();
        assert!(write_new(&file, b"second").is_err());
        assert_eq!(read_file(&file).unwrap(), "first");
    }
}
