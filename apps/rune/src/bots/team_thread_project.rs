//! Project context for Team Chat, separate from the editor and code tasks.

use app_core::error::BridgeError;
use app_core::projects::ProjectView;
use protocol::bot::{BotSkillAvailability, BotSkillProject};
use protocol::message::Request;
use protocol::team::TeamThread;
use rune::{El, ScrollSpec, col, el, row};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Combobox, ComboboxOption, ComboboxState, ControlSize,
};
use serde_json::Value;
use uuid::Uuid;

use super::state::{self, PendingKind};
use super::team_chat::{self, Pending};
use super::team_runs::Pending as RunsPending;
use crate::State;
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

#[derive(Default, Clone, Debug)]
pub(crate) enum Choice {
    #[default]
    Unchosen,
    General,
    Project(String),
}

impl Choice {
    pub(super) fn project(&self) -> Option<&str> {
        match self {
            Self::Project(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct ProjectControls {
    choosing: bool,
    picker: ComboboxState,
    preview: Option<Preview>,
}

struct Preview {
    request: Uuid,
    project_id: String,
    content: Option<BotSkillProject>,
    saving: bool,
    error: Option<String>,
}

#[cfg(test)]
pub(crate) fn preview_request(s: &State) -> Uuid {
    s.bots
        .teams
        .thread
        .project_controls
        .preview
        .as_ref()
        .unwrap()
        .request
}

pub(super) fn active_project(s: &State) -> Option<&ProjectView> {
    project(s, s.active_project_in_view()?).filter(|project| !project.missing)
}

/// The draft default: the editor's registered project when it is available.
pub(super) fn initial_choice(s: &State) -> Choice {
    active_project(s).map_or(Choice::Unchosen, |view| {
        Choice::Project(view.project.id.clone())
    })
}

pub(super) fn project<'a>(s: &'a State, id: &str) -> Option<&'a ProjectView> {
    s.editor.projects.iter().find(|view| view.project.id == id)
}

pub(super) fn label(s: &State, id: Option<&str>) -> String {
    match id {
        None => "General chat".into(),
        Some(id) => match project(s, id) {
            Some(view) if !view.missing => view.project.name.clone(),
            Some(view) => format!("{} (unavailable)", view.project.name),
            None => "Project unavailable".into(),
        },
    }
}

pub(super) fn can_send(s: &State) -> Option<&'static str> {
    if !s.daemon.supports_team_thread_projects() {
        return None;
    }
    let chat = &s.bots.teams.thread;
    if chat.selected_thread.is_some() {
        return chat
            .detail
            .is_none()
            .then_some("Wait for this thread to open.");
    }
    match &chat.choice {
        Choice::Unchosen => Some("Choose a project or General chat to send."),
        Choice::Project(id) if project(s, id).is_none_or(|view| view.missing) => {
            Some("This project is unavailable. Choose another project or General chat.")
        }
        _ => None,
    }
}

pub(super) fn code_project_unavailable(s: &State) -> bool {
    s.bots
        .teams
        .thread
        .detail
        .as_ref()
        .and_then(|detail| detail.thread.project_id.as_deref())
        .is_some_and(|id| project(s, id).is_none_or(|view| view.missing))
}

fn selected(s: &State) -> (Option<&str>, bool) {
    let chat = &s.bots.teams.thread;
    if chat.selected_thread.is_some() {
        chat.detail.as_ref().map_or((None, false), |detail| {
            (
                detail.thread.project_id.as_deref(),
                detail.thread.project_skills_disabled,
            )
        })
    } else {
        (chat.choice.project(), chat.draft_skills_disabled)
    }
}

fn choose(s: &mut State, id: &str) {
    let chat = &mut s.bots.teams.thread;
    if chat.selected_thread.is_some() || chat.posting {
        return;
    }
    let new = if id.is_empty() { None } else { Some(id) };
    if chat.choice.project() != new {
        chat.draft_skills_disabled = false;
    }
    chat.choice = new.map_or(Choice::General, |id| Choice::Project(id.into()));
    chat.new_thread = true;
    chat.project_controls = ProjectControls::default();
    chat.error = None;
}

fn close_preview(s: &mut State) {
    s.bots.teams.thread.project_controls.preview = None;
}

fn open_preview(s: &mut State) {
    let Some(project_id) = selected(s).0.map(str::to_owned) else {
        return;
    };
    let request = Uuid::new_v4();
    s.bots.teams.thread.project_controls.preview = Some(Preview {
        request,
        project_id: project_id.clone(),
        content: None,
        saving: false,
        error: None,
    });
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::ProjectPreview { request })),
        move |id| Request::BotTeamThreadPreviewSkillProject {
            id,
            project_id: project_id.clone(),
        },
    );
}

fn set_skills(s: &mut State) {
    let enabled = selected(s).1;
    let chat = &mut s.bots.teams.thread;
    let Some(preview) = chat.project_controls.preview.as_mut() else {
        return;
    };
    if chat.posting || preview.saving {
        return;
    }
    let Some(thread_id) = chat.selected_thread.clone() else {
        chat.draft_skills_disabled = !enabled;
        return;
    };
    let request = Uuid::new_v4();
    preview.request = request;
    preview.saving = true;
    preview.error = None;
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::ProjectSkills { request })),
        move |id| Request::BotTeamThreadSetProjectSkills {
            id,
            thread_id: thread_id.clone(),
            enabled,
        },
    );
}

pub(super) fn reply(
    s: &mut State,
    request: Uuid,
    is_save: bool,
    response: Result<Value, BridgeError>,
) {
    let chat = &mut s.bots.teams.thread;
    let Some(preview) = chat
        .project_controls
        .preview
        .as_mut()
        .filter(|p| p.request == request)
    else {
        return;
    };
    preview.saving = false;
    let value = match response {
        Ok(value) => value,
        Err(error) => {
            preview.error = Some(error.message);
            return;
        }
    };
    if is_save {
        if let Ok(thread) = serde_json::from_value::<TeamThread>(value)
            && let Some(detail) = chat.detail.as_mut().filter(|d| d.thread.id == thread.id)
        {
            detail.thread.project_skills_disabled = thread.project_skills_disabled;
            let id = thread.id;
            team_chat::reload_thread(s, &id);
            return;
        }
    } else if let Ok(content) = serde_json::from_value::<BotSkillProject>(value)
        && content.project_id == preview.project_id
    {
        preview.content = Some(content);
        return;
    }
    preview.error = Some("The daemon returned an unexpected Skills response.".into());
}

pub(super) fn context(s: &State, ink: &Ink, layers: &mut Vec<El>) -> El {
    let chat = &s.bots.teams.thread;
    if !s.daemon.supports_team_thread_projects() {
        return if s.daemon.supports_bot_skills() {
            theme::txt(
                "This daemon uses each bot's linked skills. Update Goko for project threads.",
                T11,
                ink.muted,
            )
            .w_full()
            .wrap()
        } else {
            el()
        };
    }
    if chat.selected_thread.is_some() && chat.detail.is_none() {
        return el();
    }
    let controls = &chat.project_controls;
    let (id, skills_disabled) = selected(s);
    let unavailable = id.is_some_and(|id| project(s, id).is_none_or(|view| view.missing));
    let draft = chat.selected_thread.is_none();
    let unchosen = draft && matches!(chat.choice, Choice::Unchosen);
    let chat_label = if unchosen {
        "No project selected".into()
    } else {
        label(s, id)
    };
    let project_label = if id.is_some() && !unavailable {
        format!("Project: {chat_label}")
    } else {
        chat_label.clone()
    };
    let kit = &s.editor.kit;
    let mut actions = row().gap(6.0).items_center().flex_wrap();
    if draft {
        actions = actions.child(
            Button::new(if id.is_some() {
                "Change project"
            } else {
                "Choose project"
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .expanded(controls.choosing)
            .disabled(chat.posting)
            .on_press(|s: &mut State| {
                let controls = &mut s.bots.teams.thread.project_controls;
                controls.choosing = !controls.choosing;
                if controls.choosing {
                    s.editor.refresh_projects();
                }
            })
            .build(kit),
        );
        if unchosen || unavailable {
            actions = actions.child(
                Button::new("General chat")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(chat.posting)
                    .on_press(|s: &mut State| choose(s, ""))
                    .build(kit),
            );
        }
    }
    if id.is_some() {
        actions = actions.child(
            Button::new("Skills")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .expanded(controls.preview.is_some())
                .on_press(open_preview)
                .build(kit)
                .key("team-thread-show-skills"),
        );
    }
    let status = if chat
        .detail
        .as_ref()
        .is_some_and(|detail| detail.active_run.is_some())
    {
        "Code task active"
    } else if chat
        .detail
        .as_ref()
        .is_some_and(|detail| detail.thread.target.is_some())
    {
        "Code target set"
    } else {
        "Chat only"
    };
    let skills = match (id, unavailable, skills_disabled) {
        (_, true, _) => "Skills unavailable".into(),
        (Some(_), _, true) => "Skills off".into(),
        (Some(_), _, false) => format!("Skills from {chat_label}"),
        _ => "No project skills".into(),
    };
    let mut body = col()
        .key("team-thread-context")
        .w_full()
        .gap(6.0)
        .padding(10.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(theme::txt(&project_label, T12M, ink.text).w_full().wrap())
        .child(
            theme::txt(&format!("{skills} · {status}"), T11, ink.muted)
                .w_full()
                .wrap(),
        );
    if unavailable {
        let help = if draft {
            "Choose another project or General chat to send."
        } else {
            "You can keep chatting here. Skills and new code tasks need this project."
        };
        body = body.child(theme::txt(help, T11, ink.warning).w_full().wrap());
    } else if unchosen {
        body = body.child(
            theme::txt(
                "Choose a project for repo skills, or chat without a project.",
                T11,
                ink.muted,
            )
            .w_full()
            .wrap(),
        );
    } else if draft && !unavailable {
        let help = if id.is_some() {
            "Use skills from trusted projects. This does not start code work."
        } else {
            "No repository skills or automatic code target."
        };
        body = body.child(theme::txt(help, T11, ink.muted).w_full().wrap());
    }
    if let Some(editor) =
        active_project(s).filter(|view| !unchosen && Some(view.project.id.as_str()) != id)
    {
        let title = format!("New thread for {}", editor.project.name);
        let project_id = editor.project.id.clone();
        body = body.child(
            theme::txt(
                &format!("Thread: {chat_label} · Editor: {}", editor.project.name),
                T11,
                ink.muted,
            )
            .w_full()
            .wrap(),
        );
        actions = actions.child(
            Button::new(&title)
                .label_with(move |font, color| {
                    rune::text(&title)
                        .font(font)
                        .color(color)
                        .max_w(210.0)
                        .truncate()
                })
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| team_chat::new_thread_for(s, Some(&project_id)))
                .build(kit),
        );
    } else if unavailable && !draft {
        actions = actions.child(
            Button::new("New thread")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(team_chat::new_thread)
                .build(kit),
        );
    }
    body = body.child(actions);
    if controls.choosing {
        let mut options = vec![ComboboxOption::new("", "General chat")];
        options.extend(
            s.editor
                .projects
                .iter()
                .filter(|view| !view.missing)
                .map(|view| {
                    let mut option = ComboboxOption::new(&view.project.id, &view.project.name);
                    option.detail = view.project.root.clone();
                    option
                }),
        );
        body = body.child(
            Combobox::new(
                "team-thread-project",
                &controls.picker,
                &options,
                |s: &mut State| &mut s.bots.teams.thread.project_controls.picker,
            )
            .label("Chat project")
            .placeholder("Choose an available project")
            .current(id)
            .width(248.0)
            .on_choose(|s: &mut State, id, _| choose(s, id))
            .build(kit, layers),
        );
        if options.len() == 1 {
            body = body.child(
                theme::txt(
                    "No available projects. Use Add Project in Editor or choose General chat.",
                    T11,
                    ink.muted,
                )
                .w_full()
                .wrap(),
            );
        }
    }
    if let Some(preview) = &controls.preview {
        preview_layers(s, ink, preview, skills_disabled, layers);
    }
    body
}

fn preview_layers(
    s: &State,
    ink: &Ink,
    preview: &Preview,
    skills_disabled: bool,
    layers: &mut Vec<El>,
) {
    let kit = &s.editor.kit;
    let mut body = col().w_full().gap(10.0);
    if let Some(content) = &preview.content {
        let missing = content.availability == BotSkillAvailability::Unavailable;
        body = body.child(
            theme::txt(
                &if missing {
                    "Project unavailable".into()
                } else {
                    format!("{} skills listed", content.skills.len())
                },
                T12M,
                if missing { ink.warning } else { ink.text },
            )
            .w_full()
            .wrap(),
        );
        body = body.child(super::project_skills::preview_skills(
            content,
            ink,
            "No skills found.",
        ));
    } else if preview.error.is_none() {
        body = body.child(theme::txt("Loading project skills…", T12, ink.muted));
    }
    if let Some(error) = &preview.error {
        body = body.child(
            theme::txt(error, T12, ink.danger)
                .role("alert")
                .w_full()
                .wrap(),
        );
        body = body.child(
            Button::new("Retry preview")
                .variant(ButtonVariant::Outline)
                .on_press(open_preview)
                .build(kit),
        );
    }
    let unavailable = preview
        .content
        .as_ref()
        .is_some_and(|content| content.availability == BotSkillAvailability::Unavailable)
        || project(s, &preview.project_id).is_some_and(|view| view.missing);
    let note = if s.bots.teams.thread.selected_thread.is_some() {
        "Changes apply on the next turn. Chat history and code permissions stay the same."
    } else {
        "This choice is saved with the first message. It does not start code work."
    };
    let panel = col().key("team-thread-skills").role("dialog").label("Project skills")
        .w(460.0).max_w(520.0).padding(16.0).gap(12.0).radius(10.0)
        .border(1.0, ink.border).fill(ink.panel)
        .child(theme::txt(&format!("Skills · {}", label(s, Some(&preview.project_id))), T14M, ink.text).w_full().wrap())
        .child(theme::txt("Use skills only from projects you trust. Team Instructions still define the roles.", T12, ink.muted).w_full().wrap())
        .child(Checkbox::new(!skills_disabled).label("Use project skills")
            .disabled(preview.saving || (unavailable && skills_disabled) || s.bots.teams.thread.posting)
            .on_toggle(set_skills).build(kit))
        .child(theme::txt(note, T11, ink.muted).w_full().wrap())
        .child(body.max_h(280.0).scroll(ScrollSpec { stick_bottom: false }))
        .child(row().justify_end().child(
            Button::new("Done").variant(ButtonVariant::Outline).on_press(close_preview).build(kit)
        )).modal(true, close_preview);
    layers.push(
        el().key("team-thread-skills-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(ink.bg.alpha(0.72))
            .a11y_hidden(),
    );
    layers.push(
        el().key("team-thread-skills-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(16.0)
            .center()
            .child(panel),
    );
}
