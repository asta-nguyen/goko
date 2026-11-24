//! Create, edit, and delete dialogs for a bot.

use protocol::bot::{BotChoice, PermissionMode};
use rune::{El, ScrollSpec, Tx, col, row};

use crate::State;
use crate::bots::state::{self, AgentOptionsState, BotForm, Dialog};
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

pub fn view(s: &State, ink: &Ink) -> El {
    let Some(dialog) = &s.bots.dialog else {
        return col();
    };
    match dialog {
        Dialog::Create(form) => form_view(s, ink, form, None),
        Dialog::Edit { bot_id, form } => form_view(s, ink, form, Some(bot_id)),
        Dialog::Delete {
            bot_id,
            delete_home,
        } => delete_view(s, ink, bot_id, *delete_home),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Name,
    Purpose,
    ExtraArgs,
}

fn text_field(
    s: &State,
    edit: &rune::edit::TextEdit,
    placeholder: &'static str,
    which: Field,
) -> El {
    rune_kit::TextInput::new(edit)
        .placeholder(placeholder)
        .width(Some(440.0))
        .on_edit(move |s: &mut State| {
            let form = s.bots.form_mut().expect("a bot form");
            match which {
                Field::Name => &mut form.name,
                Field::Purpose => &mut form.purpose,
                Field::ExtraArgs => &mut form.extra_args,
            }
        })
        .build(&s.editor.kit)
}

fn form_view(s: &State, ink: &Ink, form: &BotForm, editing: Option<&str>) -> El {
    let mut layer = Vec::new();
    let editing = editing.map(str::to_owned);
    let title = if editing.is_some() {
        "Edit bot"
    } else {
        "New bot"
    };
    let mut column = col()
        .key("bots-form")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .padding(24.0)
        .gap(10.0)
        .child(theme::txt(title, T14M, ink.text));

    column = column
        .child(field_label("Name", ink))
        .child(text_field(s, &form.name, "Scout", Field::Name))
        .child(field_label("Purpose", ink))
        .child(text_field(
            s,
            &form.purpose,
            "What this bot is for",
            Field::Purpose,
        ));

    column = column.child(field_label("Agent", ink));
    let agents: Vec<(String, String, bool)> = s
        .editor
        .acp
        .agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| (agent.id.clone(), agent.label.clone(), agent.available))
        .collect();
    if agents.is_empty() {
        column = column.child(theme::txt(
            "No ACP agent is enabled in Settings.",
            T12,
            ink.muted,
        ));
    } else {
        let mut choices = row().w_full().gap(6.0).wrap();
        for (id, label, available) in agents {
            let active = form.agent_id.as_deref() == Some(id.as_str());
            let mut button = theme::btn_sm(
                &format!("{label}{}", if available { "" } else { " (missing)" }),
                None,
                !active,
                ink,
            );
            if active {
                button = button.fill(ink.accent.alpha(0.18));
            }
            let choose = id.clone();
            choices = choices.child(button.on_press(move |s: &mut State| {
                state::switch_agent(s, &choose);
            }));
        }
        column = column.child(choices);
    }

    let options = form
        .agent_id
        .as_ref()
        .and_then(|agent| s.bots.options.get(agent));
    match options {
        Some(AgentOptionsState::Loading) => {
            column = column.child(theme::txt("Loading models…", T12, ink.muted));
        }
        Some(AgentOptionsState::Failed(options)) => {
            if let Some(error) = &options.error {
                column = column.child(theme::txt(error, T12, ink.danger));
            }
            if let Some(hint) = &options.hint {
                column = column.child(theme::txt(hint, T12, ink.muted));
            }
            column = column.child(
                theme::btn_sm("Retry", None, true, ink)
                    .on_press(|s: &mut State| state::request_agent_options(s, true)),
            );
        }
        Some(AgentOptionsState::Ready(options)) => {
            if options.models.is_empty() {
                column = column.child(theme::txt(
                    "This agent does not report its models; use Extra arguments.",
                    T12,
                    ink.muted,
                ));
            } else {
                column = column.child(field_label("Model", ink)).child(option_select(
                    s,
                    form,
                    false,
                    &options.models,
                    options.current_model.as_deref(),
                    &mut layer,
                ));
            }
            if !options.efforts.is_empty() {
                column = column
                    .child(field_label("Effort", ink))
                    .child(option_select(
                        s,
                        form,
                        true,
                        &options.efforts,
                        options.current_effort.as_deref(),
                        &mut layer,
                    ));
            }
        }
        None => {}
    }

    column = column
        .child(field_label("Extra arguments", ink))
        .child(text_field(
            s,
            &form.extra_args,
            "--model fast",
            Field::ExtraArgs,
        ));
    if let Some(options) = options.and_then(AgentOptionsState::options) {
        column = column
            .child(field_label("Permission mode", ink))
            .child(permission_row(
                form.permission_mode,
                &options.permission_modes,
                ink,
            ));
    }

    column = column.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                theme::btn_sm(
                    if form.paused { "Paused" } else { "Running" },
                    None,
                    true,
                    ink,
                )
                .on_press(|s: &mut State| {
                    if let Some(form) = s.bots.form_mut() {
                        form.paused = !form.paused;
                    }
                }),
            )
            .child(theme::txt(
                "A paused bot refuses new turns.",
                T11,
                ink.muted,
            )),
    );

    column = column.child(theme::txt(
        "This bot acts as you: it can read your files, use your accounts, and run commands.",
        T12,
        ink.warning,
    ));
    if let Some(error) = &s.bots.dialog_error {
        column = column.child(theme::txt(error, T12, ink.danger));
    }
    column = column.child(
        row()
            .gap(8.0)
            .child(
                theme::btn_sm("Save", None, false, ink)
                    .fill(ink.primary)
                    .on_press(move |s: &mut State| {
                        if editing.is_some() {
                            state::update_bot(s);
                        } else {
                            state::create_bot(s);
                        }
                    }),
            )
            .child(
                theme::btn_sm("Cancel", None, true, ink).on_press(|s: &mut State| {
                    s.bots.dialog = None;
                    s.bots.dialog_error = None;
                }),
            ),
    );
    rune_kit::root(column, layer)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
}

fn field_label(label: &str, ink: &Ink) -> El {
    theme::txt(label, T12M, ink.text)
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

fn mode_text(mode: PermissionMode) -> (&'static str, &'static str) {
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

fn permission_row(current: PermissionMode, modes: &[PermissionMode], ink: &Ink) -> El {
    let mut choices = row().w_full().gap(6.0).wrap();
    for &mode in modes {
        let (label, _) = mode_text(mode);
        let active = current == mode;
        let mut button = theme::btn_sm(label, None, !active, ink);
        if active {
            button = button.fill(ink.accent.alpha(0.18));
        }
        choices = choices.child(button.on_press(move |s: &mut State| {
            if let Some(form) = s.bots.form_mut() {
                form.permission_mode = mode;
            }
        }));
    }
    let (line, color) = if modes.is_empty() {
        (
            "This agent reports no supported permission modes.",
            ink.danger,
        )
    } else if !modes.contains(&current) {
        (
            "The saved permission mode is unavailable. Choose a supported mode to run this bot.",
            ink.danger,
        )
    } else {
        let color = if current == PermissionMode::FullAccess {
            ink.danger
        } else {
            ink.muted
        };
        (mode_text(current).1, color)
    };
    col()
        .gap(4.0)
        .child(choices)
        .child(theme::txt(line, T12, color))
}

fn delete_view(s: &State, ink: &Ink, bot_id: &str, delete_home: bool) -> El {
    let name = s
        .bots
        .entry(bot_id)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| "this bot".to_owned());
    let mut column = col()
        .key("bots-delete")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(24.0)
        .gap(10.0)
        .child(theme::txt(&format!("Delete {name}?"), T14M, ink.text))
        .child(theme::txt(
            "The bot's record, chats, and items are removed. Its Home chat stops first.",
            T12,
            ink.muted,
        ))
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    theme::btn_sm(
                        if delete_home {
                            "Delete the home folder too"
                        } else {
                            "Keep the home folder"
                        },
                        None,
                        true,
                        ink,
                    )
                    .on_press(|s: &mut State| s.bots.toggle_delete_home()),
                )
                .child(theme::txt(
                    "The folder holds SOUL.md, MEMORY.md, and memory/.",
                    T11,
                    ink.muted,
                )),
        );
    if let Some(error) = &s.bots.dialog_error {
        column = column.child(theme::txt(error, T12, ink.danger));
    }
    column.child(
        row()
            .gap(8.0)
            .child(
                theme::btn_sm("Delete bot", None, false, ink)
                    .fill(ink.danger.alpha(0.25))
                    .on_press(move |s: &mut State| state::delete_bot(s, delete_home)),
            )
            .child(
                theme::btn_sm("Cancel", None, true, ink).on_press(|s: &mut State| {
                    s.bots.dialog = None;
                    s.bots.dialog_error = None;
                }),
            ),
    )
}
