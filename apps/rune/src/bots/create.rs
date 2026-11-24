//! Create, edit, and delete dialogs for a bot.

use protocol::bot::PermissionMode;
use rune::{El, col, row};

use crate::State;
use crate::bots::state::{self, BotForm, Dialog};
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
                if let Some(form) = s.bots.form_mut() {
                    form.agent_id = Some(choose.clone());
                }
            }));
        }
        column = column.child(choices);
    }

    column = column
        .child(field_label("Extra arguments", ink))
        .child(text_field(
            s,
            &form.extra_args,
            "--model fast",
            Field::ExtraArgs,
        ))
        .child(field_label("Permission mode", ink))
        .child(permission_row(form.permission_mode, ink));
    if form.permission_mode == PermissionMode::Auto {
        column = column.child(theme::txt(
            "Dangerous: every permission request is allowed without asking you.",
            T12,
            ink.danger,
        ));
    } else if form.permission_mode == PermissionMode::ReadOnly {
        column = column.child(theme::txt(
            "The daemon denies edits, deletes, moves, and command execution. This is advisory: \
             an agent that does not ask for permission can still write.",
            T12,
            ink.muted,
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
    column
}

fn field_label(label: &str, ink: &Ink) -> El {
    theme::txt(label, T12M, ink.text)
}

fn permission_row(current: PermissionMode, ink: &Ink) -> El {
    let mut choices = row().gap(6.0);
    for (mode, label) in [
        (PermissionMode::Ask, "Ask me"),
        (PermissionMode::Auto, "Allow everything"),
        (PermissionMode::ReadOnly, "Read only"),
    ] {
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
    choices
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
