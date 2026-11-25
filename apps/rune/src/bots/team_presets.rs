//! Local team presets and native file transfer. Only confirmation writes to the daemon.

use super::state::{self, PendingKind};
use super::team_runs::{self, button, field};
use app_core::error::BridgeError;
use protocol::bot::{BotAgent, BotAgentOptions, PermissionMode};
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::file_dialog::FileDialogOptions;
use rune::{El, ScrollSpec, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState};
use serde::Deserialize;
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use crate::State;
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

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
    Removed,
    Export,
    Preview,
    Imported,
    Setup(String, TeamRole),
}

#[derive(Default)]
pub(super) struct PresetsState {
    rows: Vec<PresetRow>,
    next: Option<i64>,
    editor: Option<Editor>,
    import: Option<ImportForm>,
    export: Option<Export>,
    remove: Option<TeamPreset>,
    setup: Option<Setup>,
    busy: bool,
    notice: Option<String>,
}

#[derive(Deserialize)]
struct PresetRow {
    preset: TeamPreset,
    missing: Vec<TeamRole>,
}

#[derive(Deserialize)]
struct PresetPage {
    presets: Vec<PresetRow>,
    next: Option<i64>,
}

#[derive(Default)]
struct Editor {
    existing: Option<TeamPreset>,
    name: TextEdit,
    roster: RosterForm,
}

#[derive(Default)]
pub(super) struct RosterForm {
    picks: [ComboboxState; 3],
    members: [Option<String>; 3],
    guidance: [TextEdit; 3],
}

impl RosterForm {
    fn from_roles(roles: &TeamRoles<TeamRoleSnapshot>) -> Self {
        let mut form = Self::default();
        for (index, (_, member)) in roles.iter().enumerate() {
            form.members[index] = Some(member.bot_id.clone());
            form.guidance[index] = TextEdit::new(&member.guidance);
        }
        form
    }

    pub(super) fn roles(&self) -> Option<TeamRoles<TeamRoleSnapshot>> {
        let role = |index: usize| {
            Some(TeamRoleSnapshot {
                bot_id: self.members[index].clone()?,
                name: String::new(),
                guidance: self.guidance[index].text.clone(),
            })
        };
        Some(TeamRoles {
            pm: role(0)?,
            dev: role(1)?,
            qa: role(2)?,
        })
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
    models: [TextEdit; 3],
    efforts: [TextEdit; 3],
    agents: [ComboboxState; 3],
    submission: Option<(String, PortableTeam)>,
}

struct Setup {
    preset: TeamPreset,
    reports: [Option<String>; 3],
}

#[derive(Deserialize)]
struct Export {
    name: String,
    text: String,
    omitted_launch: bool,
}

pub(super) fn roster_view(
    s: &State,
    ink: &Ink,
    form: &RosterForm,
    get: fn(&mut State) -> &mut RosterForm,
    layer: &mut Vec<El>,
) -> El {
    let choices: Vec<_> = s
        .bots
        .list
        .iter()
        .map(|entry| {
            let mut choice = ComboboxOption::new(&entry.bot.id, &entry.bot.name);
            choice.detail = entry.bot.agent_label.clone();
            choice
        })
        .collect();
    let mut fields = col().gap(6.0);
    for (index, (_, role)) in ROLES.into_iter().enumerate() {
        fields = fields.child(
            Combobox::new(
                format!("team-role-{index}"),
                &form.picks[index],
                &choices,
                move |s: &mut State| &mut get(s).picks[index],
            )
            .label(role)
            .current(form.members[index].as_deref())
            .width(340.0)
            .on_choose(move |s: &mut State, id: &str, _: &mut Tx| {
                get(s).members[index] = Some(id.into())
            })
            .build(&s.editor.kit, layer),
        );
        if choices.is_empty() {
            fields = fields.child(theme::txt(
                "Create bots first, or import a preset.",
                T11,
                ink.muted,
            ));
        }
    }
    fields
}

fn request(s: &mut State, kind: Pending, build: impl Fn(u64) -> Request + Send + 'static) {
    state::call(
        s,
        PendingKind::Teams(team_runs::Pending::Preset(kind)),
        build,
    );
}

pub(super) fn load(s: &mut State, before: Option<i64>) {
    request(s, Pending::List(before), move |id| {
        Request::BotTeamPresetList { id, before }
    });
}

fn act(s: &mut State, kind: Pending, action: TeamPresetAction) {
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

fn editor(s: &mut State, preset: Option<TeamPreset>) {
    let mut form = Editor::default();
    if let Some(preset) = &preset {
        form.name = TextEdit::new(&preset.name);
        form.roster = RosterForm::from_roles(&preset.roles);
    }
    form.existing = preset;
    s.bots.teams.error = None;
    s.bots.teams.presets.editor = Some(form);
}

pub(super) fn from_roster(s: &mut State, roles: &TeamRoles<TeamRoleSnapshot>) {
    editor(s, None);
    s.bots.teams.presets.editor.as_mut().unwrap().roster = RosterForm::from_roles(roles);
}

fn save(s: &mut State) {
    let Some(form) = &s.bots.teams.presets.editor else {
        return;
    };
    let Some(roles) = form.roster.roles() else {
        return;
    };
    let action = TeamPresetAction::Save {
        preset_id: form.existing.as_ref().map(|p| p.id.clone()),
        revision: form.existing.as_ref().map(|p| p.revision),
        name: form.name.text.trim().into(),
        roles: Box::new(roles),
        members: Vec::new(),
        instructions: String::new(),
    };
    act(s, Pending::Saved, action);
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

fn pick_import(_s: &mut State, tx: &mut Tx) {
    tx.open_file(
        FileDialogOptions {
            title: "Import a team preset".into(),
            ..Default::default()
        }
        .filter("Team JSON", &["json"]),
        |s: &mut State, result, _| match result {
            Ok(Some(path)) => match read_file(&path) {
                Ok(text) => act(
                    s,
                    Pending::Preview,
                    TeamPresetAction::PreviewImport { text },
                ),
                Err(error) => s.bots.teams.error = Some(error.to_string()),
            },
            Ok(None) => {}
            Err(error) => s.bots.teams.error = Some(error.to_string()),
        },
    );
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
            title: "Export team preset".into(),
            file_name: Some(format!("{}.goko-team.json", clean.trim_matches('-'))),
            ..Default::default()
        }
        .filter("Team JSON", &["json"]),
        move |s: &mut State, result, _| match result {
            Ok(Some(path)) => match write_new(&path, text.as_bytes()) {
                Ok(()) => {
                    s.bots.teams.presets.export = None;
                    s.bots.teams.presets.notice = Some("Preset exported.".into());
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

fn initialize_import(preview: ImportPreview) -> ImportForm {
    let team = preview.team;
    let names = ROLES.map(|(role, _)| TextEdit::new(&team.roles.get(role).name));
    let models = ROLES
        .map(|(role, _)| TextEdit::new(team.roles.get(role).model.as_deref().unwrap_or_default()));
    let efforts = ROLES
        .map(|(role, _)| TextEdit::new(team.roles.get(role).effort.as_deref().unwrap_or_default()));
    ImportForm {
        name: TextEdit::new(&team.name),
        team,
        modes: preview.modes,
        names,
        models,
        efforts,
        agents: Default::default(),
        submission: None,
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
        role.model = nonempty(&form.models[index].text);
        role.effort = nonempty(&form.efforts[index].text);
    }
    let key = form
        .submission
        .as_ref()
        .filter(|(_, previous)| previous == &team)
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), |(id, _)| id.clone());
    form.submission = Some((key.clone(), team.clone()));
    act(
        s,
        Pending::Imported,
        TeamPresetAction::ConfirmImport {
            request_id: key,
            team: Box::new(team),
        },
    );
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn setup(s: &mut State, preset: TeamPreset) {
    s.bots.teams.presets.setup = Some(Setup {
        preset,
        reports: Default::default(),
    });
}

fn check_setup(s: &mut State, role: TeamRole) {
    let Some(setup) = &s.bots.teams.presets.setup else {
        return;
    };
    let Some(bot) = s
        .bots
        .entry(&setup.preset.roles.get(role).bot_id)
        .map(|entry| &entry.bot)
    else {
        return;
    };
    let agent = BotAgent {
        id: bot.agent_id.clone(),
        label: bot.agent_label.clone(),
        command: String::new(),
    };
    let key = setup.preset.id.clone();
    request(s, Pending::Setup(key, role), move |id| {
        Request::BotAgentOptions {
            id,
            agent: agent.clone(),
            refresh: true,
        }
    });
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    if !matches!(kind, Pending::List(_) | Pending::Setup(_, _)) {
        s.bots.teams.presets.busy = false;
    }
    let value = match response {
        Ok(value) => value,
        Err(error) => {
            s.bots.teams.error = Some(error.message);
            return;
        }
    };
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
        }),
        Pending::Preview => serde_json::from_value::<ImportPreview>(value)
            .map(|preview| panel.import = Some(initialize_import(preview))),
        Pending::Export => {
            serde_json::from_value::<Export>(value).map(|export| panel.export = Some(export))
        }
        Pending::Saved | Pending::Removed => {
            panel.editor = None;
            panel.remove = None;
            load(s, None);
            Ok(())
        }
        Pending::Imported => match serde_json::from_value::<TeamPreset>(value) {
            Ok(preset) => {
                panel.import = None;
                panel.setup = Some(Setup {
                    preset,
                    reports: Default::default(),
                });
                panel.notice = Some("Team created. No agent started.".into());
                state::request_list(s);
                load(s, None);
                Ok(())
            }
            Err(error) => Err(error),
        },
        Pending::Setup(id, role) => {
            if let Some(setup) = &mut panel.setup
                && setup.preset.id == id
            {
                let index = ROLES.iter().position(|(slot, _)| *slot == role).unwrap();
                let bot = s
                    .bots
                    .list
                    .iter()
                    .find(|e| e.bot.id == setup.preset.roles.get(role).bot_id)
                    .map(|e| &e.bot);
                if let Some(bot) = bot {
                    match serde_json::from_value::<BotAgentOptions>(value) {
                        Ok(options) => {
                            let error = options.error.or_else(|| {
                                let mode = match role { TeamRole::Pm | TeamRole::Qa => PermissionMode::ReadOnly, TeamRole::Dev => bot.permission_mode };
                                if !options.permission_modes.contains(&mode)
                                    || bot.model.as_ref().is_some_and(|id| !options.models.iter().any(|m| &m.value == id))
                                    || bot.effort.as_ref().is_some_and(|id| !options.efforts.iter().any(|m| &m.value == id))
                                { Some("The requested model, effort, or role permissions are unavailable. Fix the bot in Settings.".into()) }
                                else { None }
                            });
                            setup.reports[index] = Some(
                                error.unwrap_or_else(|| "Requested options available.".into()),
                            );
                        }
                        Err(error) => return s.bots.teams.error = Some(error.to_string()),
                    }
                }
            }
            Ok(())
        }
    };
    if let Err(error) = valid {
        s.bots.teams.error = Some(format!("Invalid team response: {error}"));
    }
}

pub(super) fn view(s: &State, ink: &Ink) -> El {
    let panel = &s.bots.teams.presets;
    let mut layer = Vec::new();
    let body = if let Some(import) = &panel.import {
        import_view(s, ink, import, &mut layer)
    } else if let Some(export) = &panel.export {
        col()
            .gap(8.0)
            .child(theme::txt("Review the exported file", T14M, ink.text))
            .child(
                theme::txt(
                    "Check purpose and guidance for private text before sharing.",
                    T12,
                    ink.warning,
                )
                .wrap(),
            )
            .child(if export.omitted_launch {
                theme::txt(
                    "Local launch overrides and extra arguments are not included.",
                    T12,
                    ink.muted,
                )
                .wrap()
            } else {
                col()
            })
            .child(theme::txt(&export.text, T11, ink.text).wrap_anywhere())
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Save JSON")
                            .icon(&theme::FILE_DOWN)
                            .variant(ButtonVariant::Submit)
                            .on_press_tx(save_export)
                            .build(&s.editor.kit),
                    )
                    .child(button(s, "Cancel", |s| s.bots.teams.presets.export = None)),
            )
    } else if let Some(preset) = &panel.remove {
        let (id, revision) = (preset.id.clone(), preset.revision);
        col()
            .gap(8.0)
            .child(theme::txt(&format!("Remove {}?", preset.name), T14M, ink.text).wrap())
            .child(theme::txt(
                "The bots and any runs are kept.",
                T12,
                ink.muted,
            ))
            .child(
                row()
                    .gap(8.0)
                    .child(button(s, "Remove preset", move |s| {
                        act(
                            s,
                            Pending::Removed,
                            TeamPresetAction::Remove {
                                preset_id: id.clone(),
                                revision,
                            },
                        )
                    }))
                    .child(button(s, "Cancel", |s| s.bots.teams.presets.remove = None)),
            )
    } else if let Some(form) = &panel.editor {
        let mut body = col()
            .gap(8.0)
            .child(theme::txt("Team preset", T14M, ink.text))
            .child(field(
                s,
                "team-preset-name",
                &form.name,
                "Team name",
                1,
                |s| &mut s.bots.teams.presets.editor.as_mut().unwrap().name,
            ))
            .child(roster_view(
                s,
                ink,
                &form.roster,
                |s| &mut s.bots.teams.presets.editor.as_mut().unwrap().roster,
                &mut layer,
            ));
        for (index, (_, role)) in ROLES.into_iter().enumerate() {
            body = body
                .child(theme::txt(
                    &format!("{role} guidance (optional)"),
                    T12M,
                    ink.text,
                ))
                .child(field(
                    s,
                    &format!("role-guidance-{index}"),
                    &form.roster.guidance[index],
                    "Instructions for this team only",
                    2,
                    move |s| {
                        &mut s
                            .bots
                            .teams
                            .presets
                            .editor
                            .as_mut()
                            .unwrap()
                            .roster
                            .guidance[index]
                    },
                ));
        }
        body.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Save preset")
                        .variant(ButtonVariant::Submit)
                        .disabled(
                            panel.busy
                                || form.roster.roles().is_none()
                                || form.name.text.trim().is_empty(),
                        )
                        .on_press(save)
                        .build(&s.editor.kit),
                )
                .child(button(s, "Cancel", |s| s.bots.teams.presets.editor = None)),
        )
    } else if let Some(setup) = &panel.setup {
        let mut body = col()
            .gap(8.0)
            .child(theme::txt(&setup.preset.name, T14M, ink.text))
            .child(
                theme::txt(
                    "Setup checks use the local provider. They do not send a task.",
                    T12,
                    ink.muted,
                )
                .wrap(),
            );
        for (index, (role, label)) in ROLES.into_iter().enumerate() {
            body = body
                .child(theme::txt(
                    &format!("{label}: {}", setup.preset.roles.get(role).name),
                    T12M,
                    ink.text,
                ))
                .child(
                    theme::txt(
                        setup.reports[index]
                            .as_deref()
                            .unwrap_or("Setup not checked"),
                        T12,
                        ink.muted,
                    )
                    .wrap(),
                )
                .child(button(s, &format!("Check {label} setup"), move |s| {
                    check_setup(s, role)
                }));
        }
        let preset = setup.preset.clone();
        body.child(
            row()
                .gap(8.0)
                .child(button(s, "Run with preset", move |s| {
                    team_runs::begin(s, Some(preset.clone()))
                }))
                .child(button(s, "Back to presets", |s| {
                    s.bots.teams.presets.setup = None
                })),
        )
    } else {
        preset_list(s, ink)
    };
    let mut page = col()
        .gap(8.0)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if let Some(notice) = &panel.notice {
        page = page.child(theme::txt(notice, T12, ink.muted));
    }
    page.child(body).children(layer)
}

fn preset_list(s: &State, ink: &Ink) -> El {
    let panel = &s.bots.teams.presets;
    let mut body = col().gap(10.0).child(
        row()
            .gap(8.0)
            .wrap()
            .child(
                Button::new("New preset")
                    .icon(&theme::PLUS)
                    .variant(ButtonVariant::Submit)
                    .on_press(|s| editor(s, None))
                    .build(&s.editor.kit),
            )
            .child(
                Button::new("Import JSON")
                    .icon(&theme::FILE_UP)
                    .variant(ButtonVariant::Outline)
                    .disabled(panel.busy)
                    .on_press_tx(pick_import)
                    .build(&s.editor.kit),
            ),
    );
    if panel.rows.is_empty() {
        body = body.child(
            theme::txt(
                "Save a roster once, then reuse it for any local project.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    for row_info in &panel.rows {
        let preset = &row_info.preset;
        let mut buttons = row().gap(8.0).wrap();
        let copy = preset.clone();
        if row_info.missing.is_empty() {
            let setup_preset = copy.clone();
            let (id, revision) = (copy.id.clone(), copy.revision);
            buttons = buttons
                .child(button(s, "Run with preset", move |s| {
                    team_runs::begin(s, Some(copy.clone()))
                }))
                .child(
                    Button::new("Export JSON")
                        .icon(&theme::FILE_DOWN)
                        .variant(ButtonVariant::Outline)
                        .disabled(panel.busy)
                        .on_press(move |s| {
                            act(
                                s,
                                Pending::Export,
                                TeamPresetAction::Export {
                                    preset_id: id.clone(),
                                    revision,
                                },
                            )
                        })
                        .build(&s.editor.kit),
                )
                .child(button(s, "Check setup", move |s| {
                    setup(s, setup_preset.clone())
                }));
        }
        let edit_preset = preset.clone();
        let copy_preset = preset.clone();
        let remove = preset.clone();
        buttons = buttons
            .child(button(s, "Edit", move |s| {
                editor(s, Some(edit_preset.clone()))
            }))
            .child(button(s, "Duplicate", move |s| {
                from_roster(s, &copy_preset.roles);
            }))
            .child(button(s, "Remove", move |s| {
                s.bots.teams.presets.remove = Some(remove.clone())
            }));
        let roles = ROLES
            .map(|(role, label)| {
                let member = preset.roles.get(role);
                let name = s
                    .bots
                    .entry(&member.bot_id)
                    .map_or(member.name.as_str(), |entry| entry.bot.name.as_str());
                format!(
                    "{label}: {name}{}",
                    if row_info.missing.contains(&role) || s.bots.entry(&member.bot_id).is_none() {
                        " (missing)"
                    } else {
                        ""
                    }
                )
            })
            .join("  /  ");
        body = body.child(
            col()
                .gap(6.0)
                .padding(10.0)
                .border(1.0, ink.border)
                .radius(8.0)
                .child(theme::txt(&preset.name, T14M, ink.text).wrap())
                .child(theme::txt(&roles, T12, ink.muted).wrap())
                .child(buttons),
        );
    }
    if let Some(before) = panel.next {
        body = body.child(button(s, "More presets", move |s| load(s, Some(before))));
    }
    body
}

fn import_view(s: &State, ink: &Ink, import: &ImportForm, layer: &mut Vec<El>) -> El {
    let mut content = col().gap(8.0)
        .child(theme::txt("Review imported team", T14M, ink.text))
        .child(theme::txt("This creates three new bots. Review the text and local provider choices. Setup is not checked; no agent will start.", T12, ink.muted).wrap())
        .child(field(s, "import-team-name", &import.name, "Team name", 1, |s| &mut s.bots.teams.presets.import.as_mut().unwrap().name));
    let agents = [
        ComboboxOption::new("devin", "Devin"),
        ComboboxOption::new("claude", "Claude"),
        ComboboxOption::new("opencode", "OpenCode"),
        ComboboxOption::new("gemini", "Gemini"),
        ComboboxOption::new("codex", "Codex"),
    ];
    for (index, (role, label)) in ROLES.into_iter().enumerate() {
        let bot = import.team.roles.get(role);
        let read_only = matches!(role, TeamRole::Pm | TeamRole::Qa);
        let choices = if read_only { &agents[..4] } else { &agents[..] };
        let mode = if read_only {
            "read-only"
        } else if bot.agent_id == "devin" {
            "accept-edits"
        } else {
            "ask"
        };
        content = content
            .child(theme::txt(
                &format!(
                    "{label} / {}",
                    if import.submission.is_none() {
                        mode
                    } else {
                        import.modes.get(role).as_str()
                    }
                ),
                T12M,
                ink.text,
            ))
            .child(field(
                s,
                &format!("import-role-name-{index}"),
                &import.names[index],
                "Bot name",
                1,
                move |s| &mut s.bots.teams.presets.import.as_mut().unwrap().names[index],
            ))
            .child(
                Combobox::new(
                    format!("import-role-agent-{index}"),
                    &import.agents[index],
                    choices,
                    move |s: &mut State| {
                        &mut s.bots.teams.presets.import.as_mut().unwrap().agents[index]
                    },
                )
                .label("Local agent")
                .current(Some(&bot.agent_id))
                .width(340.0)
                .on_choose(move |s: &mut State, id: &str, _: &mut Tx| {
                    let form = s.bots.teams.presets.import.as_mut().unwrap();
                    let chosen = match role {
                        TeamRole::Pm => &mut form.team.roles.pm,
                        TeamRole::Dev => &mut form.team.roles.dev,
                        TeamRole::Qa => &mut form.team.roles.qa,
                    };
                    if chosen.agent_id != id {
                        chosen.agent_id = id.into();
                        form.models[index] = TextEdit::new("");
                        form.efforts[index] = TextEdit::new("");
                    }
                })
                .build(&s.editor.kit, layer),
            )
            .child(theme::txt(
                "Model ID / effort (empty uses agent default)",
                T11,
                ink.muted,
            ))
            .child(field(
                s,
                &format!("import-role-model-{index}"),
                &import.models[index],
                "Model ID",
                1,
                move |s| &mut s.bots.teams.presets.import.as_mut().unwrap().models[index],
            ))
            .child(field(
                s,
                &format!("import-role-effort-{index}"),
                &import.efforts[index],
                "Effort",
                1,
                move |s| &mut s.bots.teams.presets.import.as_mut().unwrap().efforts[index],
            ))
            .child(
                theme::txt(
                    &format!("Purpose: {}\nGuidance: {}", bot.purpose, bot.guidance),
                    T12,
                    ink.muted,
                )
                .wrap_anywhere(),
            );
    }
    content.child(
        row()
            .gap(8.0)
            .child(
                Button::new("Create team")
                    .variant(ButtonVariant::Submit)
                    .disabled(s.bots.teams.presets.busy)
                    .on_press(confirm_import)
                    .build(&s.editor.kit),
            )
            .child(
                Button::new("Cancel")
                    .disabled(s.bots.teams.presets.busy)
                    .on_press(|s: &mut State| s.bots.teams.presets.import = None)
                    .build(&s.editor.kit),
            ),
    )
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
