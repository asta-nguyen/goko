//! The Skills section of a bot's Settings: the linked projects, the project
//! picker, and the read-only skill preview a link is confirmed from.

use protocol::bot::{
    BotProjectSkill, BotSkillAvailability, BotSkillDelivery, BotSkillProject, BotSkillProjectsView,
};
use rune::{El, col, row};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::State;
use crate::theme::{self, Ink, T11, T11M, T12, T12M};

/// A bot links at most this many projects, like the daemon.
const MAX_LINKED: usize = 20;

/// The Settings section's loaded view and its in-flight picker state.
#[derive(Default)]
pub struct SkillsState {
    pub loaded: Option<BotSkillProjectsView>,
    pub error: Option<String>,
    pub picking: bool,
    pub pending: bool,
}

/// The section body the Settings form mounts on its card.
pub(super) fn view(s: &State, ink: &Ink) -> El {
    let skills = &s.bots.skills;
    let mut body = col()
        .key("bot-skill-section")
        .w_full()
        .gap(12.0)
        .child(intro(s, ink));
    if let Some(loaded) = &skills.loaded {
        body = body.child(delivery(loaded.delivery, ink));
    }
    if let Some(error) = &skills.error {
        body = body.child(error_line(error, ink));
    }
    let at_cap = skills
        .loaded
        .as_ref()
        .is_some_and(|loaded| loaded.linked.len() >= MAX_LINKED);
    body = body.child(header(ink, skills.picking, skills.pending, at_cap));
    if skills.picking {
        body = body.child(picker(s, ink, skills.loaded.as_ref(), skills.pending));
    }
    match &skills.loaded {
        Some(loaded) if loaded.linked.is_empty() => {
            if !skills.picking {
                body = body.child(theme::txt("No projects linked.", T12M, ink.text));
            }
        }
        Some(loaded) => {
            body = body.child(linked_list(s, ink, loaded, skills.pending));
            if at_cap {
                body = body.child(
                    theme::txt(
                        &format!(
                            "You can link up to {MAX_LINKED} projects. Unlink one to add another."
                        ),
                        T11,
                        ink.muted,
                    )
                    .key("bot-skill-cap")
                    .w_full()
                    .wrap(),
                );
            }
            body = body.child(
                theme::txt(
                    "Changes apply on the next turn. Chat history stays.",
                    T11,
                    ink.muted,
                )
                .key("bot-skill-unlink-note")
                .w_full()
                .wrap(),
            );
        }
        None if skills.error.is_some() => body = body.child(retry(s)),
        None => body = body.child(loading(s, ink)),
    }
    body
}

fn intro(s: &State, ink: &Ink) -> El {
    theme::txt(
        if s.daemon.supports_team_thread_projects() {
            "Use project skills in Home Chat. Team Chat uses its own project. A link does not change the bot's working directory or permissions."
        } else {
            "Use a project's skills in chat without changing where the bot works or what it can run."
        },
        T12,
        ink.muted,
    )
    .key("bot-skill-intro")
    .w_full()
    .wrap()
}

/// How the bot's agent is offered the linked skills, never whether it used one.
fn delivery(delivery: BotSkillDelivery, ink: &Ink) -> El {
    let copy = match delivery {
        BotSkillDelivery::ReadOnDemand => "The bot reads linked skills on demand.",
        BotSkillDelivery::Claude => {
            "Claude can load linked skills directly, or read them on demand."
        }
    };
    theme::txt(copy, T11, ink.muted)
        .key("bot-skill-delivery")
        .w_full()
        .wrap()
}

fn error_line(error: &str, ink: &Ink) -> El {
    theme::txt(error, T11, ink.danger)
        .key("bot-skill-error")
        .role("alert")
        .w_full()
        .wrap()
}

fn header(ink: &Ink, picking: bool, pending: bool, at_cap: bool) -> El {
    let mut link = theme::btn_sm("Link a project", Some((&theme::PLUS, 14.0)), true, ink)
        .key("bot-skill-link");
    if picking {
        link = link
            .disabled(true)
            .help("Choose a project below, or cancel the picker");
    } else if pending {
        link = link
            .disabled(true)
            .help("Wait for the current change to finish");
    } else if at_cap {
        link = link.disabled(true).help(format!(
            "A bot can link up to {MAX_LINKED} projects. Unlink one first"
        ));
    } else {
        link = link.on_press(|s: &mut State| super::state::open_skill_picker(s));
    }
    row()
        .key("bot-skill-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(theme::txt("Linked projects", T12M, ink.text))
        .child(link)
}

fn loading(s: &State, ink: &Ink) -> El {
    row()
        .key("bot-skill-loading")
        .gap(8.0)
        .items_center()
        .child(theme::working_spinner(12.0, ink, &s.editor.kit))
        .child(theme::txt("Loading skills…", T11, ink.muted))
}

fn retry(s: &State) -> El {
    row().key("bot-skill-retry").w_full().justify_end().child(
        Button::new("Retry")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| super::state::refresh_skill_projects(s))
            .build(&s.editor.kit),
    )
}

fn linked_list(s: &State, ink: &Ink, loaded: &BotSkillProjectsView, pending: bool) -> El {
    let mut list = col().key("bot-skill-linked").w_full().gap(2.0);
    for project in &loaded.linked {
        list = list.child(linked_row(s, ink, project, pending));
    }
    list
}

fn linked_row(s: &State, ink: &Ink, project: &BotSkillProject, pending: bool) -> El {
    let unavailable = project.availability == BotSkillAvailability::Unavailable;
    let mut details = col().grow(1.0).min_w(0.0).gap(2.0).child(
        theme::txt(
            &project.name,
            T12M,
            if unavailable { ink.muted } else { ink.text },
        )
        .w_full()
        .truncate(),
    );
    if unavailable {
        details = details.child(unavailable_badge(ink)).child(
            theme::txt(
                "This project cannot be found. Unlink it, or restore it and refresh.",
                T11,
                ink.muted,
            )
            .w_full()
            .wrap(),
        );
    } else {
        if !project.truncated || !project.skills.is_empty() {
            details = details.child(theme::txt(
                &skill_count(project.skills.len()),
                T11,
                ink.muted,
            ));
        }
        if project.truncated {
            details = details.child(
                theme::txt("Some skills were not listed.", T11, ink.muted)
                    .w_full()
                    .wrap(),
            );
        }
    }
    let id = project.project_id.clone();
    row()
        .key(format!("bot-skill-linked:{}", project.project_id))
        .w_full()
        .py(6.0)
        .gap(8.0)
        .items_center()
        .child(details)
        .child(
            Button::new("Unlink")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(pending)
                .help("Unlink takes effect on the next turn")
                .on_press(move |s: &mut State| super::state::set_skill_project(s, &id, false))
                .build(&s.editor.kit)
                .key(format!("bot-skill-unlink:{}", project.project_id)),
        )
}

fn skill_count(count: usize) -> String {
    match count {
        0 => "No skills yet".into(),
        1 => "1 skill".into(),
        count => format!("{count} skills"),
    }
}

fn unavailable_badge(ink: &Ink) -> El {
    row()
        .gap(4.0)
        .items_center()
        .child(theme::ic(&theme::TRIANGLE_ALERT, 12.0, ink.warning))
        .child(theme::txt("Unavailable", T11M, ink.warning))
}

/// The picker a project is chosen from, or the preview it opens before the
/// link is confirmed.
fn picker(s: &State, ink: &Ink, loaded: Option<&BotSkillProjectsView>, pending: bool) -> El {
    let preview = loaded.and_then(|loaded| loaded.preview.as_ref());
    let mut panel = col()
        .key("bot-skill-picker")
        .role("group")
        .label("Link a project")
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(6.0)
        .fill(ink.text.alpha(0.05))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(theme::txt(
                    if preview.is_some() {
                        "Preview"
                    } else {
                        "Choose a project"
                    },
                    T12M,
                    ink.text,
                ))
                .child(if preview.is_none() {
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(pending)
                        .on_press(|s: &mut State| super::state::close_skill_picker(s))
                        .build(&s.editor.kit)
                        .key("bot-skill-picker-cancel")
                } else {
                    col()
                }),
        );
    if let Some(preview) = preview {
        return panel.child(preview_body(s, ink, preview, pending));
    }
    panel = panel.child(
        theme::txt(
            "Choose a project to preview its skills. Nothing is linked until you confirm.",
            T11,
            ink.muted,
        )
        .w_full()
        .wrap(),
    );
    if pending {
        panel = panel.child(working(s, ink));
    }
    let linked: Vec<&str> = loaded
        .map(|loaded| {
            loaded
                .linked
                .iter()
                .map(|project| project.project_id.as_str())
                .collect()
        })
        .unwrap_or_default();
    let available = s
        .editor
        .projects
        .iter()
        .filter(|project| !project.missing)
        .count();
    let mut projects = col().w_full().gap(2.0);
    let mut shown = 0;
    for project in &s.editor.projects {
        if project.missing || linked.contains(&project.project.id.as_str()) {
            continue;
        }
        shown += 1;
        projects = projects.child(project_row(
            ink,
            &project.project.id,
            &project.project.name,
            pending,
        ));
    }
    if shown == 0 {
        let copy = if s.editor.projects.is_empty() {
            if s.editor.projects_loading {
                "Loading projects…"
            } else if s.editor.projects_error.is_some() {
                "Projects could not be loaded."
            } else {
                "No local projects are registered. Add one in the sidebar first."
            }
        } else if available == 0 {
            "No registered project is available right now."
        } else {
            "Every available project is already linked."
        };
        panel = panel.child(theme::txt(copy, T11, ink.muted).w_full().wrap());
    } else {
        panel = panel.child(projects);
    }
    panel
}

fn project_row(ink: &Ink, project_id: &str, name: &str, pending: bool) -> El {
    let mut item = row()
        .key(format!("bot-skill-pick:{project_id}"))
        .w_full()
        .h(30.0)
        .px(6.0)
        .gap(8.0)
        .items_center()
        .radius(6.0)
        .role("button")
        .label(name);
    if pending {
        return item
            .disabled(true)
            .help("Wait for the current change to finish")
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(theme::txt(name, T12, ink.muted).w_full().truncate()),
            )
            .child(theme::ic(&theme::CHEVRON_RIGHT, 14.0, ink.muted));
    }
    let id = project_id.to_owned();
    item = item
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .on_press(move |s: &mut State| super::state::preview_skill_project(s, &id));
    item.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .child(theme::txt(name, T12, ink.text).w_full().truncate()),
    )
    .child(theme::ic(&theme::CHEVRON_RIGHT, 14.0, ink.muted))
}

fn preview_body(s: &State, ink: &Ink, preview: &BotSkillProject, pending: bool) -> El {
    let unavailable = preview.availability == BotSkillAvailability::Unavailable;
    let id = preview.project_id.clone();
    let mut body = col()
        .key("bot-skill-preview")
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        theme::txt(&preview.name, T12M, ink.text)
                            .w_full()
                            .truncate(),
                    ),
                )
                .child(if unavailable {
                    unavailable_badge(ink)
                } else {
                    theme::txt(&skill_count(preview.skills.len()), T11, ink.muted)
                }),
        )
        .child(
            theme::txt(
                if unavailable {
                    "This project is unavailable, so it cannot be linked right now."
                } else {
                    "Link only projects you trust. Skills give the bot instructions, not new permissions."
                },
                T11,
                if unavailable { ink.warning } else { ink.muted },
            )
            .w_full()
            .wrap(),
        )
        ;
    if pending {
        body = body.child(working(s, ink));
    }
    body.child(
        row()
            .w_full()
            .items_center()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(pending)
                    .on_press(|s: &mut State| super::state::close_skill_picker(s))
                    .build(&s.editor.kit)
                    .key("bot-skill-preview-cancel"),
            )
            .child(
                Button::new("Link")
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .disabled(pending || unavailable)
                    .help(if unavailable {
                        "This project is unavailable"
                    } else {
                        "Link this project to this bot"
                    })
                    .on_press(move |s: &mut State| super::state::set_skill_project(s, &id, true))
                    .build(&s.editor.kit)
                    .key("bot-skill-preview-link"),
            ),
    )
    .child(preview_skills(
        preview,
        ink,
        "This project has no skills yet. You can link it to pick up skills added later.",
    ))
}

pub(super) fn preview_skills(project: &BotSkillProject, ink: &Ink, empty: &str) -> El {
    let mut list = col()
        .key(format!("bot-skill-preview-list:{}", project.project_id))
        .w_full()
        .gap(6.0);
    if project.skills.is_empty() {
        let copy = if project.availability == BotSkillAvailability::Unavailable {
            "Its skills cannot be read while the project is unavailable."
        } else if project.truncated {
            "Some skills were not listed."
        } else {
            empty
        };
        return list.child(theme::txt(copy, T11, ink.muted).w_full().wrap());
    }
    for (index, skill) in project.skills.iter().enumerate() {
        list = list.child(skill_entry(index, skill, ink));
    }
    if project.truncated {
        list = list.child(
            theme::txt("Some skills were not listed.", T11, ink.muted)
                .w_full()
                .wrap(),
        );
    }
    list
}

fn skill_entry(index: usize, skill: &BotProjectSkill, ink: &Ink) -> El {
    col()
        .key(format!("bot-skill-preview-item:{index}"))
        .w_full()
        .gap(2.0)
        .child(theme::txt(&skill.name, T12M, ink.text))
        .child(
            theme::txt(&skill.description, T11, ink.muted)
                .w_full()
                .wrap(),
        )
}

fn working(s: &State, ink: &Ink) -> El {
    row()
        .key("bot-skill-working")
        .gap(6.0)
        .items_center()
        .child(theme::working_spinner(11.0, ink, &s.editor.kit))
        .child(theme::txt("Updating…", T11, ink.muted))
}
