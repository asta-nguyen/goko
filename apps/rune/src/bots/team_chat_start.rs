//! The Target sheet: the project, branch and test commands a thread runs
//! workers against, and the command-line parsing that turns checks into one line.

use super::state::{self, PendingKind};
use super::team_runs;
use app_core::error::BridgeError;
use protocol::message::Request;
use protocol::team::{TeamCheck, TeamThreadDetail};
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
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

/// The sheet's width.
const SHEET_WIDTH: f32 = 520.0;
/// A start may run at most this many checks.
const CHECK_LINES: usize = 5;

#[derive(Clone, Debug)]
pub(crate) enum Pending {
    Settings { project_id: Option<String> },
    Target,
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
    pub(crate) pending: bool,
    pub(crate) error: Option<String>,
}

impl StartSheet {
    fn new() -> Self {
        Self {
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
            pending: false,
            error: None,
        }
    }

    fn invalid_reason(&self, thread: bool) -> Option<String> {
        if self.pending {
            return Some("Saving…".into());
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
        if !self.trust {
            return Some("Confirm that you trust this project".into());
        }
        if !thread {
            return Some("Send a message first to start a thread".into());
        }
        None
    }
}

/// Open the Target sheet, prefilled from the thread's target or the remembered settings.
pub(super) fn open_target(s: &mut State) {
    let sheet = StartSheet::new();
    let current = s
        .bots
        .teams
        .thread
        .detail
        .as_ref()
        .and_then(|detail| detail.target.clone());
    let thread_project = s
        .bots
        .teams
        .thread
        .detail
        .as_ref()
        .and_then(|detail| detail.thread.project_id.clone());
    s.bots.teams.thread.start = Some(sheet);
    s.editor.refresh_projects();
    match current {
        Some(target) => {
            if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
                sheet.project = Some(target.project_id.clone());
                sheet.base = Some(target.base_ref.clone());
                sheet.command = TextEdit::new(command_line(&target.checks));
            }
            request_branches(s, &target.project_id);
        }
        None => {
            if let Some(project) = thread_project {
                if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
                    sheet.project = Some(project.clone());
                }
                request_branches(s, &project);
                request_settings(s, Some(project));
            } else {
                request_settings(s, None);
            }
        }
    }
}

pub(super) fn close(s: &mut State) {
    s.bots.teams.thread.start = None;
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
        sheet.trust = false;
    }
}

#[cfg(test)]
pub(crate) fn pick_branch_for_test(s: &mut State, reference: &str) {
    pick_branch(s, reference);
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
    let matches_sheet = s
        .bots
        .teams
        .thread
        .start
        .as_ref()
        .is_some_and(|sheet| sheet.project.as_deref() == Some(project));
    if !matches_sheet {
        return;
    }
    let root = s
        .editor
        .projects
        .iter()
        .find(|view| view.project.id == project)
        .map(|view| view.project.root.clone());
    let outcome = match result {
        Ok(ReplyData::WorktreeBranches(branches)) => {
            let current = branches
                .branches
                .iter()
                .find(|branch| {
                    root.as_deref().is_some_and(|root| {
                        branch
                            .checked_out_at
                            .as_deref()
                            .is_some_and(|at| same_path(at, root))
                    })
                })
                .map(|branch| branch.name.clone());
            let refs: Vec<ComboboxOption> = branches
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
                .collect();
            Ok((refs, current))
        }
        Err(error) => Err(error.clone()),
        _ => return,
    };
    let Some(sheet) = s.bots.teams.thread.start.as_mut() else {
        return;
    };
    match outcome {
        Ok((refs, current)) => {
            sheet.error = None;
            if sheet.base.is_none()
                && let Some(name) = current
            {
                let reference = format!("refs/heads/{name}");
                if refs.iter().any(|option| option.id == reference) {
                    sheet.base = Some(reference);
                }
            }
            sheet.refs = Some(refs);
        }
        Err(error) => sheet.error = Some(error),
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let a = std::path::Path::new(a);
    let b = std::path::Path::new(b);
    a == b || a.canonicalize().ok() == b.canonicalize().ok()
}

/// Saves the selected thread's target; the reply carries the refreshed thread.
pub(crate) fn save_target(s: &mut State) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    let Some(team_id) = s.bots.teams.thread.team_id.clone() else {
        return;
    };
    let Some(sheet) = s.bots.teams.thread.start.as_mut() else {
        return;
    };
    if sheet.pending || sheet.invalid_reason(true).is_some() {
        return;
    }
    let (Some(project_id), Some(base_ref)) = (sheet.project.clone(), sheet.base.clone()) else {
        return;
    };
    let Ok(checks) = parse_command_line(&sheet.command.text) else {
        return;
    };
    sheet.pending = true;
    sheet.error = None;
    state::call(
        s,
        PendingKind::Teams(team_runs::Pending::Start(Pending::Target)),
        move |id| Request::BotTeamThreadSetTarget {
            id,
            team_id: team_id.clone(),
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            base_ref: base_ref.clone(),
            checks: checks.clone(),
            trust: true,
        },
    );
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    match kind {
        Pending::Target => {
            let detail: Result<TeamThreadDetail, String> =
                response.map_err(|error| error.message).and_then(|value| {
                    serde_json::from_value(value).map_err(|_| {
                        "The daemon returned an unexpected target response.".to_owned()
                    })
                });
            match detail {
                Ok(detail) => {
                    s.bots.teams.thread.start = None;
                    if s.bots.teams.thread.selected_thread.as_deref()
                        == Some(detail.thread.id.as_str())
                    {
                        s.bots.teams.thread.detail = Some(detail);
                    }
                }
                Err(error) => {
                    if let Some(sheet) = s.bots.teams.thread.start.as_mut() {
                        sheet.pending = false;
                        sheet.error = Some(error);
                    }
                }
            }
        }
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
    let bound = s
        .bots
        .teams
        .thread
        .detail
        .as_ref()
        .and_then(|detail| detail.thread.project_id.clone());
    let mut body = col().w_full().gap(14.0);
    if let Some(bound) = &bound {
        let name = s
            .editor
            .projects
            .iter()
            .find(|view| &view.project.id == bound)
            .map_or(bound.as_str(), |view| view.project.name.as_str());
        body = body.child(field(
            "Project",
            "This thread is fixed to this project.",
            theme::txt(name, T12M, ink.text),
            ink,
        ));
    } else {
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
    }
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
            .on_edit(|s: &mut State| {
                let sheet = s.bots.teams.thread.start.as_mut().unwrap();
                sheet.trust = false;
                &mut sheet.command
            })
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
    body = body.child(
        Checkbox::new(sheet.trust)
            .label("I trust this project to run these commands on this computer")
            .on_toggle(|s: &mut State| {
                let sheet = s.bots.teams.thread.start.as_mut().unwrap();
                sheet.trust = !sheet.trust;
            })
            .build(kit),
    );
    if let Some(error) = &sheet.error {
        body = body.child(theme::txt(error, T12, ink.danger).w_full().wrap());
    }
    let mut cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .icon(&theme::X)
        .disabled(sheet.pending)
        .on_press(close);
    if sheet.pending {
        cancel = cancel.help("Wait for the target to save");
    }
    let mut primary = Button::new("Save")
        .variant(ButtonVariant::Submit)
        .disabled(reason.is_some())
        .on_press(save_target);
    if let Some(reason) = reason {
        primary = primary.help(reason);
    }
    let mut panel = col()
        .key("team-target-sheet")
        .role("dialog")
        .label("Set target")
        .w(SHEET_WIDTH)
        .max_h(640.0)
        .padding(16.0)
        .radius(10.0)
        .fill(ink.panel)
        .gap(12.0)
        .child(theme::txt("Set target", T14M, ink.text))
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
