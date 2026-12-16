//! The bot form (New bot in the main panel, Settings tab when editing) and
//! the delete confirmation.

use protocol::bot::{BotChoice, PermissionMode};
use rune::{El, ScrollSpec, Tx, col, el, row};
use rune_kit::{Button, ButtonVariant};

use crate::State;
use crate::bots::state::{self, AgentOptionsState, BotForm, Dialog};
use crate::settings::field;
use crate::theme::{self, Ink, T11ST, T12, T12M, T14M};

/// The form's content column is at most this wide.
const FORM_WIDTH: f32 = 640.0;

/// New bot: the form in the main panel, beside the list.
pub fn form_view(s: &State, ink: &Ink, form: &BotForm) -> El {
    form_layout(s, ink, form, None)
}

/// The Settings tab: the selected bot in the edit form.
pub fn settings_view(s: &State, ink: &Ink) -> El {
    match &s.bots.dialog {
        Some(Dialog::Edit { bot_id, form }) if s.bots.selected.as_deref() == Some(bot_id) => {
            form_layout(s, ink, form, Some(bot_id))
        }
        _ => col()
            .key("bots-form")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(theme::txt("Loading settings…", T12, ink.muted)),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Name,
    Purpose,
    ExtraArgs,
}

fn form_text(s: &mut State, which: Field) -> &mut rune::edit::TextEdit {
    let form = s.bots.form_mut().expect("a bot form");
    match which {
        Field::Name => &mut form.name,
        Field::Purpose => &mut form.purpose,
        Field::ExtraArgs => &mut form.extra_args,
    }
}

fn text_field(
    s: &State,
    edit: &rune::edit::TextEdit,
    placeholder: &'static str,
    which: Field,
) -> El {
    rune_kit::TextInput::new(edit)
        .placeholder(placeholder)
        .width(Some(360.0))
        .on_edit(move |s: &mut State| form_text(s, which))
        .build(&s.editor.kit)
}

/// A titled group of fields on a card.
fn section(title: &str, ink: &Ink, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(theme::txt(&title.to_uppercase(), T11ST, ink.muted))
        .child(
            body.w_full()
                .padding(16.0)
                .radius(8.0)
                .border(1.0, ink.border)
                .fill(ink.panel),
        )
}

fn form_layout(s: &State, ink: &Ink, form: &BotForm, editing: Option<&str>) -> El {
    let kit = &s.editor.kit;
    let mut layer = Vec::new();
    let mut content = col().w_full().max_w(FORM_WIDTH).gap(20.0);
    if editing.is_none() {
        content = content.child(
            col()
                .gap(4.0)
                .child(theme::txt("New bot", T14M, ink.text))
                .child(theme::txt(
                    "Give it a name, a purpose, and an agent. You can change all of it later in \
                 Settings.",
                    T12,
                    ink.muted,
                )),
        );
    }

    content = content.child(section(
        "Identity",
        ink,
        col()
            .gap(14.0)
            .child(field(
                "Name",
                "Shown in the bot list and in requests between bots.",
                text_field(s, &form.name, "e.g. Scout", Field::Name),
                ink,
            ))
            .child(field(
                "Purpose",
                "What this bot is for. Saved in the bot's SOUL.md.",
                rune_kit::TextArea::new(&form.purpose)
                    .placeholder("e.g. Reviews pull requests and keeps the changelog")
                    .width(None)
                    .auto_grow(2, 6)
                    .on_edit(|s: &mut State| form_text(s, Field::Purpose))
                    .build(kit),
                ink,
            )),
    ));

    let options = form
        .agent_id
        .as_ref()
        .and_then(|agent| s.bots.options.get(agent));
    content = content.child(section(
        "Agent and model",
        ink,
        agent_body(s, ink, form, options, &mut layer),
    ));
    content = content.child(section(
        "Permissions",
        ink,
        permissions_body(ink, form, options),
    ));
    if editing.is_some() && s.daemon.supports_bot_skills() {
        content = content.child(section("Skills", ink, super::project_skills::view(s, ink)));
    }
    if editing.is_some() {
        content = content.child(section(
            "Status",
            ink,
            col().child(
                rune_kit::Switch::new(form.paused)
                    .label("Pause this bot")
                    .description("A paused bot refuses new turns until you resume it.")
                    .on_toggle(|s: &mut State| {
                        if let Some(form) = s.bots.form_mut() {
                            form.paused = !form.paused;
                        }
                    })
                    .build(kit),
            ),
        ));
    }
    content = content.child(
        rune_kit::Collapsible::new("Advanced", form.advanced_open)
            .on_toggle(|s: &mut State| {
                if let Some(form) = s.bots.form_mut() {
                    form.advanced_open = !form.advanced_open;
                }
            })
            .child(field(
                "Extra arguments",
                "Added to the agent's command line, split like a shell would.",
                text_field(s, &form.extra_args, "--model fast", Field::ExtraArgs),
                ink,
            ))
            .build(kit),
    );
    if let Some(bot_id) = editing {
        let bot_id = bot_id.to_owned();
        content = content.child(section(
            "Danger zone",
            ink,
            row()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(theme::txt("Delete this bot", T12M, ink.text))
                        .child(theme::txt(
                            "Removes its record, chats, and items. You choose whether to keep \
                             its home folder.",
                            T12,
                            ink.muted,
                        )),
                )
                .child(
                    Button::new("Delete bot…")
                        .variant(ButtonVariant::Danger)
                        .on_press(move |s: &mut State| state::open_delete(s, &bot_id))
                        .build(kit),
                ),
        ));
    }

    let scroller = col()
        .key("bots-form")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .padding(24.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content);
    rune_kit::root(
        col()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(scroller)
            .child(footer(s, ink, form, editing.is_some())),
        layer,
    )
    .grow(1.0)
    .min_w(0.0)
    .min_h(0.0)
}

fn agent_body(
    s: &State,
    ink: &Ink,
    form: &BotForm,
    options: Option<&AgentOptionsState>,
    layer: &mut Vec<El>,
) -> El {
    let mut body = col().gap(14.0);
    let agents: Vec<(String, String, bool)> = s
        .editor
        .acp
        .agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| (agent.id.clone(), agent.label.clone(), agent.available))
        .collect();
    let choices = if agents.is_empty() {
        theme::txt("No ACP agent is enabled in Settings.", T12, ink.muted)
    } else {
        let mut choices = row().w_full().gap(6.0).flex_wrap();
        for (id, label, available) in agents {
            let active = form.agent_id.as_deref() == Some(id.as_str());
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
                state::switch_agent(s, &id);
            }));
        }
        choices
    };
    body = body.child(field(
        "Agent",
        "The ACP agent this bot runs on. Enable more in Settings → ACP agents.",
        choices,
        ink,
    ));
    match options {
        Some(AgentOptionsState::Loading) => {
            body = body.child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(theme::working_spinner(12.0, ink, &s.editor.kit))
                    .child(theme::txt("Loading models…", T12, ink.muted)),
            );
        }
        Some(AgentOptionsState::Failed(options)) => {
            let mut failed = col().gap(6.0);
            if let Some(error) = &options.error {
                failed = failed.child(theme::txt(error, T12, ink.danger));
            }
            if let Some(hint) = &options.hint {
                failed = failed.child(theme::txt(hint, T12, ink.muted));
            }
            // In a row so the button keeps its own width instead of
            // stretching across the card.
            body = body.child(
                failed.child(
                    row().child(
                        Button::new("Retry")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut State| state::request_agent_options(s, true))
                            .build(&s.editor.kit),
                    ),
                ),
            );
        }
        Some(AgentOptionsState::Ready(options)) => {
            if options.models.is_empty() {
                body = body.child(theme::txt(
                    "This agent does not report its models; use Extra arguments.",
                    T12,
                    ink.muted,
                ));
            } else {
                body = body.child(field(
                    "Model",
                    "Agent default uses whatever model the agent picks.",
                    option_select(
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
                    option_select(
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
    body
}

fn permissions_body(ink: &Ink, form: &BotForm, options: Option<&AgentOptionsState>) -> El {
    let mut body = col().gap(14.0);
    body = match options.and_then(AgentOptionsState::options) {
        Some(options) => body.child(field(
            "Permission mode",
            "What the bot may do without asking you.",
            permission_row(
                Some(form.permission_mode),
                &options.permission_modes,
                ink,
                |s: &mut State, mode| {
                    if let Some(form) = s.bots.form_mut() {
                        form.permission_mode = mode;
                    }
                },
            ),
            ink,
        )),
        None => body.child(theme::txt(
            "The permission modes load with the agent's options.",
            T12,
            ink.muted,
        )),
    };
    body.child(acts_as_you(ink))
}

pub(super) fn acts_as_you(ink: &Ink) -> El {
    row()
        .gap(6.0)
        .items_center()
        .child(theme::ic(&theme::TRIANGLE_ALERT, 14.0, ink.warning))
        .child(theme::txt(
            "This bot acts as you: it can read your files, use your accounts, and run commands.",
            T12,
            ink.muted,
        ))
}

fn footer(s: &State, ink: &Ink, form: &BotForm, editing: bool) -> El {
    let kit = &s.editor.kit;
    let changed = form.changed();
    let mut bar = row()
        .key("bots-form-footer")
        .w_full()
        .px(24.0)
        .py(12.0)
        .gap(8.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], ink.border);
    let note = match &s.bots.dialog_error {
        Some(error) => theme::txt(error, T12, ink.danger),
        None if editing && changed => theme::txt("Unsaved changes", T12, ink.muted),
        None => el(),
    };
    bar = bar.child(note.grow(1.0).min_w(0.0));
    let (cancel, primary) = if editing {
        ("Revert", "Save")
    } else {
        ("Cancel", "Create bot")
    };
    bar.child(
        Button::new(cancel)
            .variant(ButtonVariant::Outline)
            .disabled(editing && !changed)
            .on_press(|s: &mut State| state::close_dialog(s))
            .build(kit),
    )
    .child(
        Button::new(primary)
            .variant(ButtonVariant::Submit)
            .disabled(!changed || form.name.text.trim().is_empty())
            .on_press(move |s: &mut State| {
                if editing {
                    state::update_bot(s);
                } else {
                    state::create_bot(s);
                }
            })
            .build(kit),
    )
}

fn option_select(
    s: &State,
    form: &BotForm,
    effort: bool,
    choices: &[BotChoice],
    default: Option<&str>,
    layer: &mut Vec<El>,
) -> El {
    let name = |value| {
        choices
            .iter()
            .find(|choice| choice.value == value)
            .map(|choice| choice.name.as_str())
    };
    let default_name = default.and_then(name).map_or_else(
        || "Agent default".into(),
        |name| format!("Agent default ({name})"),
    );
    let mut options = vec![rune_kit::ComboboxOption::new("", &default_name)];
    options.extend(choices.iter().map(|choice| {
        let mut option = rune_kit::ComboboxOption::new(&choice.value, &choice.name);
        option.detail = choice.description.clone().unwrap_or_default();
        option
    }));
    let (key, label, picker, current) = if effort {
        (
            "bot-effort",
            "Effort",
            &form.effort_picker,
            form.effort.as_deref(),
        )
    } else {
        (
            "bot-model",
            "Model",
            &form.model_picker,
            form.model.as_deref(),
        )
    };
    let help = current
        .map(|value| name(value).unwrap_or(value))
        .unwrap_or(&default_name);
    rune_kit::Combobox::new(key, picker, &options, move |s: &mut State| {
        let form = s.bots.form_mut().expect("a bot form");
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
        if let Some(form) = s.bots.form_mut() {
            let value = (!id.is_empty()).then(|| id.to_owned());
            if effort {
                form.effort = value;
            } else {
                form.model = value;
            }
        }
    })
    .build(&s.editor.kit, layer)
}

pub(super) fn mode_text(mode: PermissionMode) -> (&'static str, &'static str) {
    match mode {
        PermissionMode::Ask => ("Ask", "Asks you before edits and commands."),
        PermissionMode::AcceptEdits => (
            "Accept edits",
            "Edits files without asking; asks before commands.",
        ),
        PermissionMode::Auto => (
            "Auto",
            "The agent's own reviewer approves what it judges safe and asks you about the rest.",
        ),
        PermissionMode::FullAccess => (
            "Full access",
            "Dangerous: everything is allowed without asking you.",
        ),
        PermissionMode::ReadOnly => (
            "Read only",
            "The agent runs in its read-only mode, and the daemon refuses anything but reads, searches, and fetches.",
        ),
    }
}

pub(super) fn permission_row(
    current: Option<PermissionMode>,
    modes: &[PermissionMode],
    ink: &Ink,
    pick: fn(&mut State, PermissionMode),
) -> El {
    let mut choices = row().w_full().gap(6.0).flex_wrap();
    for &mode in modes {
        let (label, _) = mode_text(mode);
        let active = current == Some(mode);
        let tone = if mode == PermissionMode::FullAccess {
            ink.danger
        } else {
            ink.accent
        };
        let mut button = theme::btn_sm(label, None, true, ink);
        if active {
            button = button.fill(tone.alpha(0.18)).border(1.0, tone);
        }
        choices = choices.child(button.on_press(move |s: &mut State| pick(s, mode)));
    }
    let (line, color) = if modes.is_empty() {
        (
            "This agent reports no supported permission modes.",
            ink.danger,
        )
    } else if current.is_some_and(|current| !modes.contains(&current)) {
        (
            "The saved permission mode is unavailable. Choose a supported mode to run this bot.",
            ink.danger,
        )
    } else if let Some(current) = current {
        let color = if current == PermissionMode::FullAccess {
            ink.danger
        } else {
            ink.muted
        };
        (mode_text(current).1, color)
    } else {
        ("Choose a permission mode.", ink.muted)
    };
    col()
        .w_full()
        .gap(6.0)
        .child(choices)
        .child(theme::txt(line, T12, color))
}

/// The delete confirmation, in the main panel.
pub fn delete_view(s: &State, ink: &Ink, bot_id: &str, delete_home: bool) -> El {
    let kit = &s.editor.kit;
    let name = s
        .bots
        .entry(bot_id)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| "this bot".to_owned());
    let mut card = col()
        .key("bots-delete")
        .role("dialog")
        .label("Delete bot")
        .w_full()
        .max_w(520.0)
        .padding(20.0)
        .gap(14.0)
        .radius(10.0)
        .border(1.0, ink.danger.alpha(0.4))
        .fill(ink.panel)
        .child(theme::txt(&format!("Delete {name}?"), T14M, ink.text))
        .child(theme::txt(
            "The bot's record, chats, and items are removed. Its Home chat stops first. This \
             cannot be undone.",
            T12,
            ink.muted,
        ))
        .child(
            rune_kit::Checkbox::new(delete_home)
                .label("Also delete the home folder")
                .description("The folder holds SOUL.md, MEMORY.md, and memory/.")
                .on_toggle(|s: &mut State| s.bots.toggle_delete_home())
                .build(kit),
        );
    if let Some(error) = &s.bots.dialog_error {
        card = card.child(theme::txt(error, T12, ink.danger));
    }
    if s.bots.project_runs.has_runs() {
        card = card.child(
            theme::txt(
                "Project run history will be removed. Git worktrees and branches will be kept.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    card = card.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut State| state::close_dialog(s))
                    .build(kit),
            )
            .child(
                Button::new("Delete bot")
                    .variant(ButtonVariant::Danger)
                    .disabled(s.bots.project_runs.active())
                    .on_press(move |s: &mut State| state::delete_bot(s, delete_home))
                    .build(kit),
            ),
    );
    col()
        .grow(1.0)
        .min_h(0.0)
        .padding(24.0)
        .items_center()
        .child(card)
}
