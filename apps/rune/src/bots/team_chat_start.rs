//! The Start sheet: the task, project, branch and test command a team run
//! starts with, and the command-line parsing that turns checks into one line.

use super::state::{self, PendingKind};
use super::team_runs;
use app_core::error::BridgeError;
use protocol::message::Request;
use protocol::team::{BotTeamRun, BotTeamRunInput, TeamCheck, TeamSelection};
use rune::edit::TextEdit;
use rune::{El, ScrollSpec, Tx, col, el, row};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Combobox, ComboboxOption, ComboboxState, TextArea,
};
use serde::Deserialize;
use serde_json::Value;

use crate::State;
use crate::editor::backend::{Job, ReplyData, Req};
use crate::settings::field;
use crate::theme::{self, Ink, T11, T12, T14M};

/// The sheet's width.
const SHEET_WIDTH: f32 = 520.0;
/// A start may run at most this many checks.
const CHECK_LINES: usize = 5;

#[derive(Clone, Debug)]
pub(crate) enum Pending {
    Settings { project_id: Option<String> },
    Start { request_id: String },
}

#[derive(Clone, PartialEq)]
pub(crate) struct StartInput {
    project_id: String,
    base_ref: String,
    team: TeamSelection,
    brief: String,
    checks: Vec<TeamCheck>,
    thread_id: Option<String>,
}

#[derive(Deserialize)]
struct StartSettings {
    project_id: Option<String>,
    base_ref: Option<String>,
    #[serde(default)]
    checks: Vec<TeamCheck>,
    #[serde(default)]
    suggested: bool,
}

pub(crate) struct StartSheet {
    pub(crate) brief: TextEdit,
    pub(crate) project: Option<String>,
    pub(crate) base: Option<String>,
    pub(crate) command: TextEdit,
    pub(crate) trust: bool,
    pub(crate) suggested: bool,
    saved_command: Option<String>,
    settings_pending: Option<Option<String>>,
    pub(crate) projects_picker: ComboboxState,
    pub(crate) branches_picker: ComboboxState,
    pub(crate) refs: Option<Vec<ComboboxOption>>,
    submitted: Option<(String, StartInput)>,
    pub(crate) pending: bool,
    pub(crate) error: Option<String>,
}

impl StartSheet {
    fn new(task: &str) -> Self {
        let mut brief = TextEdit::new(task);
        brief.focused = true;
        Self {
            brief,
            project: None,
            base: None,
            command: TextEdit::new(""),
            trust: false,
            suggested: false,
            saved_command: None,
            settings_pending: None,
            projects_picker: ComboboxState::default(),
            branches_picker: ComboboxState::default(),
            refs: None,
            submitted: None,
            pending: false,
            error: None,
        }
    }

    /// The command needs a confirmation that the owner trusts the project.
    pub(crate) fn needs_trust(&self) -> bool {
        let command = self.command.text.trim();
        !command.is_empty() && (self.suggested || self.saved_command.as_deref() != Some(command))
    }

    fn invalid_reason(&self, thread: bool) -> Option<String> {
        if self.pending {
            return Some("Starting…".into());
        }
        if self.brief.text.trim().is_empty() {
            return Some("Describe the task first".into());
        }
        if self.project.is_none() {
            return Some("Choose a project".into());
        }
        if self.base.is_none() {
            return Some("Choose a branch".into());
        }
        if let Err(error) = parse_command_line(&self.command.text) {
            return Some(error);
        }
        if self.needs_trust() && !self.trust {
            return Some("Confirm that you trust this project".into());
        }
        if !thread {
            return Some("Send a message first to start a thread".into());
        }
        None
    }
}

/// Open the Start sheet, with the brief a card carries or the thread's first owner post.
pub(super) fn open(s: &mut State, brief: Option<String>) {
    let task = brief
        .filter(|text| !text.trim().is_empty())
        .or_else(|| first_owner_post(s))
        .unwrap_or_default();
    s.bots.teams.thread.start = Some(StartSheet::new(&task));
    s.editor.refresh_projects();
    request_settings(s, None);
}

pub(super) fn close(s: &mut State) {
    s.bots.teams.thread.start = None;
}

fn first_owner_post(s: &State) -> Option<String> {
    let detail = s.bots.teams.thread.detail.as_ref()?;
    detail
        .posts
        .iter()
        .find(|post| post.kind == protocol::team::TeamPostKind::Owner)
        .map(|post| post.text.clone())
}

fn request_settings(s: &mut State, project_id: Option<String>) {
    let Some(team_id) = s.bots.teams.thread.team_id.clone() else {
        return;
    };
    let Some(sheet) = s.bots.teams.thread.start.as_mut() else {
        return;
    };
    if sheet.settings_pending == Some(project_id.clone()) {
        return;
    }
    sheet.settings_pending = Some(project_id.clone());
    state::call(
        s,
        PendingKind::Teams(team_runs::Pending::Start(Pending::Settings {
            project_id: project_id.clone(),
        })),
        move |id| Request::BotTeamThreadStartSettings {
            id,
            team_id: team_id.clone(),
            project_id: project_id.clone(),
        },
    );
}

fn pick_project(s: &mut State, project: &str) {
    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
        sheet.project = Some(project.to_owned());
        sheet.base = None;
        sheet.refs = None;
        sheet.branches_picker = ComboboxState::default();
        sheet.saved_command = None;
        sheet.suggested = false;
        sheet.command = TextEdit::new("");
        sheet.trust = false;
        sheet.error = None;
    }
    request_branches(s, project);
    request_settings(s, Some(project.to_owned()));
}

fn pick_branch(s: &mut State, reference: &str) {
    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
        sheet.base = Some(reference.to_owned());
    }
}

fn request_branches(s: &mut State, project: &str) {
    let sent = s.editor.backend.send(Job::project(Req::WorktreeBranches {
        project_id: project.to_owned(),
    }));
    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
        sheet.refs = None;
        if !sent {
            sheet.error = Some("Could not load branches. Select the project again.".into());
        }
    }
}

pub(super) fn on_branches(s: &mut State, project: &str, result: &Result<ReplyData, String>) {
    let Some(sheet) = s.bots.teams.thread.start.as_mut() else {
        return;
    };
    if sheet.project.as_deref() != Some(project) {
        return;
    }
    match result {
        Ok(ReplyData::WorktreeBranches(branches)) => {
            sheet.error = None;
            sheet.refs = Some(
                branches
                    .bases
                    .iter()
                    .map(|reference| {
                        let namespace = if reference.kind == "local" {
                            "heads"
                        } else {
                            "remotes"
                        };
                        let mut choice = ComboboxOption::new(
                            format!("refs/{namespace}/{}", reference.name),
                            &reference.name,
                        );
                        choice.detail = if namespace == "heads" {
                            "Local branch".into()
                        } else {
                            "Remote-tracking branch".into()
                        };
                        choice
                    })
                    .collect(),
            );
        }
        Err(error) => sheet.error = Some(error.clone()),
        _ => {}
    }
}

pub(crate) fn submit(s: &mut State) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    let Some(preset) = team_runs::selected_preset(s) else {
        return;
    };
    let Some(sheet) = s.bots.teams.thread.start.as_ref() else {
        return;
    };
    if sheet.pending || sheet.invalid_reason(true).is_some() {
        return;
    }
    let (Some(project), Some(base)) = (sheet.project.clone(), sheet.base.clone()) else {
        return;
    };
    let Ok(checks) = parse_command_line(&sheet.command.text) else {
        return;
    };
    let input = StartInput {
        project_id: project,
        base_ref: base,
        team: TeamSelection::Preset {
            preset_id: preset.id.clone(),
            revision: preset.revision,
        },
        brief: sheet.brief.text.trim().to_owned(),
        checks,
        thread_id: Some(thread_id),
    };
    let (key, input) = match &sheet.submitted {
        Some((key, known)) if known == &input => (key.clone(), input),
        _ => (uuid::Uuid::new_v4().to_string(), input),
    };
    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
        sheet.submitted = Some((key.clone(), input.clone()));
        sheet.pending = true;
        sheet.error = None;
    }
    state::call(
        s,
        PendingKind::Teams(team_runs::Pending::Start(Pending::Start {
            request_id: key.clone(),
        })),
        move |id| Request::BotTeamRunStart {
            id,
            input: BotTeamRunInput {
                request_id: key.clone(),
                project_id: input.project_id.clone(),
                base_ref: input.base_ref.clone(),
                team: input.team.clone(),
                brief: input.brief.clone(),
                checks: input.checks.clone(),
                thread_id: input.thread_id.clone(),
            },
        },
    );
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    match kind {
        Pending::Settings { project_id } => {
            let Some(sheet) = s.bots.teams.thread.start.as_mut() else {
                return;
            };
            if sheet.settings_pending != Some(project_id.clone()) {
                return;
            }
            sheet.settings_pending = None;
            let settings: StartSettings =
                match response.map_err(|error| error.message).and_then(|value| {
                    serde_json::from_value(value).map_err(|_| {
                        "The daemon returned an unexpected Start settings response.".to_owned()
                    })
                }) {
                    Ok(settings) => settings,
                    Err(error) => {
                        sheet.error = Some(error);
                        return;
                    }
                };
            if let Some(requested) = &project_id
                && settings.project_id.as_deref() != Some(requested.as_str())
            {
                return;
            }
            let command = command_line(&settings.checks);
            sheet.error = None;
            sheet.project = settings.project_id.clone().or(project_id.clone());
            sheet.base = settings.base_ref.clone();
            sheet.command = TextEdit::new(&command);
            sheet.suggested = settings.suggested;
            sheet.saved_command = (!settings.suggested)
                .then(|| command.clone())
                .filter(|text| !text.is_empty());
            sheet.trust = false;
            if let Some(project) = sheet.project.clone() {
                request_branches(s, &project);
            }
        }
        Pending::Start { request_id } => {
            if let Some(sheet) = s.bots.teams.thread.start.as_mut()
                && sheet
                    .submitted
                    .as_ref()
                    .is_some_and(|(id, _)| id != &request_id)
            {
                return;
            }
            match response {
                Ok(value) => match serde_json::from_value::<BotTeamRun>(value) {
                    Ok(_) => {
                        s.bots.teams.thread.start = None;
                        if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
                            super::team_chat::reload_thread(s, &thread_id);
                        }
                        super::team_chat::reload_threads(s);
                    }
                    Err(_) => {
                        if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
                            sheet.pending = false;
                            sheet.error = Some(
                                "The daemon returned an unexpected Start response.".to_owned(),
                            );
                        }
                    }
                },
                Err(error) => {
                    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
                        sheet.pending = false;
                        sheet.error = Some(error.message);
                    }
                }
            }
        }
    }
}

/// The checks as a command line, one per line.
pub(crate) fn command_line(checks: &[TeamCheck]) -> String {
    checks
        .iter()
        .map(|check| {
            std::iter::once(check.program.as_str())
                .chain(check.args.iter().map(String::as_str))
                .map(quote_word)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn quote_word(word: &str) -> String {
    if word.is_empty() || word.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        format!("\"{}\"", word.replace('"', "\\\""))
    } else {
        word.to_owned()
    }
}

/// Split a command line into checks: one per non-empty line, each a program
/// and its arguments with simple double-quote support.
pub(crate) fn parse_command_line(text: &str) -> Result<Vec<TeamCheck>, String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err("Enter a test command".into());
    }
    if lines.len() > CHECK_LINES {
        return Err("Use at most 5 checks".into());
    }
    lines.into_iter().map(parse_line).collect()
}

fn parse_line(line: &str) -> Result<TeamCheck, String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ch => {
                current.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return Err("Close the quote in the test command".into());
    }
    if started {
        words.push(current);
    }
    let mut words = words.into_iter().filter(|word| !word.is_empty());
    let Some(program) = words.next() else {
        return Err("Enter a test command".into());
    };
    Ok(TeamCheck {
        program,
        args: words.collect(),
    })
}

fn suggestion_source(s: &State, project: &str) -> &'static str {
    let root = s
        .editor
        .projects
        .iter()
        .find(|view| view.project.id == project)
        .map_or("", |view| view.project.root.as_str());
    if std::path::Path::new(root).join("Cargo.toml").is_file() {
        "Cargo.toml"
    } else {
        "package.json"
    }
}

/// The sheet panel. The caller mounts it as a modal layer and appends the
/// popover layers its Comboboxes push.
pub(super) fn view(s: &State, ink: &Ink, sheet: &StartSheet, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let thread = s.bots.teams.thread.selected_thread.is_some();
    let reason = sheet.invalid_reason(thread);
    let projects: Vec<ComboboxOption> = s
        .editor
        .projects
        .iter()
        .filter(|view| !view.missing)
        .map(|view| {
            let mut choice = ComboboxOption::new(&view.project.id, &view.project.name);
            choice.detail = view.project.root.clone();
            choice
        })
        .collect();
    let refs = sheet.refs.as_deref().unwrap_or_default();
    let mut body = col().w_full().gap(14.0);
    body = body.child(field(
        "Task",
        "What should the team change?",
        TextArea::new(&sheet.brief)
            .placeholder("Describe the task")
            .width(None)
            .auto_grow(3, 8)
            .on_edit(|s: &mut State| &mut s.bots.teams.thread.start.as_mut().unwrap().brief)
            .build(kit),
        ink,
    ));
    body = body.child(field(
        "Project",
        "Goko creates a separate checkout for this task.",
        Combobox::new(
            "team-start-project",
            &sheet.projects_picker,
            &projects,
            |s: &mut State| &mut s.bots.teams.thread.start.as_mut().unwrap().projects_picker,
        )
        .label("Project")
        .placeholder("Choose a project")
        .current(sheet.project.as_deref())
        .width(SHEET_WIDTH - 32.0)
        .on_choose(|s: &mut State, id: &str, _: &mut Tx| pick_project(s, id))
        .build(kit, layer),
        ink,
    ));
    let mut branch = Combobox::new(
        "team-start-branch",
        &sheet.branches_picker,
        refs,
        |s: &mut State| &mut s.bots.teams.thread.start.as_mut().unwrap().branches_picker,
    )
    .label("Branch")
    .placeholder("Choose a branch")
    .current(sheet.base.as_deref())
    .width(SHEET_WIDTH - 32.0)
    .on_choose(|s: &mut State, id: &str, _: &mut Tx| pick_branch(s, id));
    if sheet.project.is_none() {
        branch = branch.disabled(true).help("Choose a project first");
    }
    body = body.child(field(
        "Branch",
        "The task starts from this branch.",
        branch.build(kit, layer),
        ink,
    ));
    if sheet.project.is_some() && sheet.refs.is_none() {
        body = body.child(theme::txt("Loading branches…", T11, ink.muted));
    } else if sheet.refs.as_ref().is_some_and(Vec::is_empty) {
        body = body.child(theme::txt(
            "This project has no usable Git branches.",
            T12,
            ink.muted,
        ));
    }
    body = body.child(field(
        "Test command",
        "One check per line, at most five.",
        TextArea::new(&sheet.command)
            .placeholder("cargo test")
            .width(None)
            .auto_grow(1, CHECK_LINES)
            .on_edit(|s: &mut State| &mut s.bots.teams.thread.start.as_mut().unwrap().command)
            .build(kit),
        ink,
    ));
    if sheet.suggested
        && let Some(project) = sheet.project.as_deref()
    {
        body = body.child(theme::txt(
            &format!("Suggested from {}", suggestion_source(s, project)),
            T11,
            ink.muted,
        ));
    }
    if sheet.needs_trust() {
        body = body.child(
            Checkbox::new(sheet.trust)
                .label("I trust this project to run this command")
                .on_toggle(|s: &mut State| {
                    let sheet = s.bots.teams.thread.start.as_mut().unwrap();
                    sheet.trust = !sheet.trust;
                })
                .build(kit),
        );
    }
    if let Some(error) = &sheet.error {
        body = body.child(theme::txt(error, T12, ink.danger).w_full().wrap());
    }
    let mut cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .icon(&theme::X)
        .disabled(sheet.pending)
        .on_press(close);
    if sheet.pending {
        cancel = cancel.help("Wait for the start to finish");
    }
    let mut primary = Button::new("Start")
        .variant(ButtonVariant::Submit)
        .disabled(reason.is_some())
        .on_press(submit);
    if let Some(reason) = reason {
        primary = primary.help(reason);
    }
    let mut panel = col()
        .key("team-start-sheet")
        .role("dialog")
        .label("Start code task")
        .w(SHEET_WIDTH)
        .max_h(640.0)
        .padding(16.0)
        .radius(10.0)
        .fill(ink.panel)
        .gap(12.0)
        .child(theme::txt("Start code task", T14M, ink.text))
        .child(theme::txt(
            "Tests run on this computer in a separate checkout. Only use projects you trust.",
            T12,
            ink.warning,
        ))
        .child(body.max_h(470.0).scroll(ScrollSpec {
            stick_bottom: false,
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(cancel.build(kit))
                .child(primary.build(kit)),
        );
    for shadow in kit.shadow_layers(&kit.elevation.md) {
        panel = panel.box_shadow(shadow);
    }
    panel.modal(true, close)
}

/// The scrim and the centred layer a Start sheet mounts in.
pub(super) fn layers(s: &State, ink: &Ink, sheet: &StartSheet) -> Vec<El> {
    let mut popovers = Vec::new();
    let panel = view(s, ink, sheet, &mut popovers);
    let mut layers = vec![
        el().key("team-start-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(ink.bg.alpha(0.72))
            .a11y_hidden(),
        el().key("team-start-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(16.0)
            .center()
            .child(panel),
    ];
    layers.extend(popovers);
    layers
}
