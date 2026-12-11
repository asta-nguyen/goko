//! The team list and native team-file transfer. Only confirmation writes to the daemon.

use super::state::{self, PendingKind};
use super::team_form;
use super::team_runs::{self, button, field};
use app_core::error::BridgeError;
use protocol::bot::PermissionMode;
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::file_dialog::FileDialogOptions;
use rune::{El, Tx, col, row};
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
    models: [TextEdit; 3],
    efforts: [TextEdit; 3],
    agents: [ComboboxState; 3],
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

/// The agent every starter bot starts on: the one a new bot would get.
pub(super) fn starter_agent(agents: &[app_core::acp::AcpAgent]) -> String {
    state::default_agent(agents).unwrap_or_else(|| "claude".into())
}

/// Review the built-in Lead/PM, Dev and QA team before any bot is created.
pub(super) fn use_starter(s: &mut State) {
    let team = starter_team(&starter_agent(&s.editor.acp.agents));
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
        role.model = nonempty(&form.models[index].text);
        role.effort = nonempty(&form.efforts[index].text);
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

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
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

fn import_view(s: &State, ink: &Ink, import: &ImportForm, layer: &mut Vec<El>) -> El {
    let (title, note) = if import.starter {
        (
            "Review starter team",
            "This creates three new bots: a lead who also acts as PM, a developer and QA, each with Full access like a new bot. The lead can run workers from the start. Change any name or agent here; after creating, edit each bot's mode and purpose on its page, and members and roles in the team settings. Setup is not checked; no agent will start.",
        )
    } else {
        (
            "Review imported team",
            "This creates three new bots. Review the text and local provider choices. Setup is not checked; no agent will start.",
        )
    };
    let mut content = col()
        .gap(8.0)
        .child(theme::txt(title, T14M, ink.text))
        .child(theme::txt(note, T12, ink.muted).wrap())
        .child(field(
            s,
            "import-team-name",
            &import.name,
            "Team name",
            1,
            |s| &mut s.bots.teams.presets.import.as_mut().unwrap().name,
        ));
    let agents = [
        ComboboxOption::new("devin", "Devin"),
        ComboboxOption::new("claude", "Claude"),
        ComboboxOption::new("opencode", "OpenCode"),
        ComboboxOption::new("gemini", "Gemini"),
        ComboboxOption::new("codex", "Codex"),
    ];
    for (index, (role, label)) in ROLES.into_iter().enumerate() {
        let bot = import.team.roles.get(role);
        let read_only = !import.starter && matches!(role, TeamRole::Pm | TeamRole::Qa);
        let choices = if read_only { &agents[..4] } else { &agents[..] };
        // The starter's modes come from the daemon, so an older daemon that
        // gives the team file's safe modes is shown truthfully.
        let mode = if import.starter {
            import.modes.get(role).as_str()
        } else if read_only {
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
    let busy = s.bots.teams.presets.busy;
    let mut create = Button::new("Create team")
        .variant(ButtonVariant::Submit)
        .disabled(busy)
        .on_press(confirm_import);
    let mut cancel = Button::new("Cancel")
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
            .child(create.build(&s.editor.kit))
            .child(cancel.build(&s.editor.kit)),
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
