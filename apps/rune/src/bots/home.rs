//! The Home tab: items grouped by status, the selected item's description,
//! done-means, and comments, and the owner's New item, Comment, Mark done,
//! and Cancel item actions.

use protocol::bot::{Author, BotItem, BotItemDetail, ItemEventKind, ItemStatus};
use rune::{El, ScrollSpec, col, el, row};
use rune_kit::{Button, ButtonVariant};

use crate::State;
use crate::bots::state;
use crate::theme::{self, Ink, T11, T11M, T11ST, T12, T12M, T14M};

pub fn view(s: &State, ink: &Ink) -> El {
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(theme::txt("Items", T12M, ink.text))
                .child(theme::count_badge(s.bots.items.len(), ink)),
        )
        .child(
            theme::btn_sm("New item", Some((&theme::PLUS, 14.0)), true, ink).on_press(
                |s: &mut State| {
                    s.bots.item_form = Some(state::ItemForm::default());
                },
            ),
        );
    col()
        .key("bots-home")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .child(header)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .gap(16.0)
                .child(item_list(s, ink))
                .child(el().w(1.0).h_full().fill(ink.border))
                .child(detail(s, ink)),
        )
}

fn status_label(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::NeedsYou => "Needs you",
        ItemStatus::InProgress => "In progress",
        ItemStatus::Planned => "Planned",
        ItemStatus::Waiting => "Waiting",
        ItemStatus::Done => "Done",
        ItemStatus::Cancelled => "Cancelled",
    }
}

fn item_list(s: &State, ink: &Ink) -> El {
    let mut list = col()
        .key("bot-items")
        .w(280.0)
        .h_full()
        .min_h(0.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if s.bots.items.is_empty() {
        return list
            .gap(4.0)
            .child(theme::txt("No items yet.", T14M, ink.text))
            .child(
                theme::txt(
                    "The bot adds items here as it works. You can add one with New item.",
                    T12,
                    ink.muted,
                )
                .w_full()
                .wrap(),
            );
    }
    for (label, statuses) in [
        ("Needs you", &[ItemStatus::NeedsYou][..]),
        ("In progress", &[ItemStatus::InProgress][..]),
        ("Planned", &[ItemStatus::Planned, ItemStatus::Waiting][..]),
        ("Closed", &[ItemStatus::Done, ItemStatus::Cancelled][..]),
    ] {
        let items: Vec<&BotItem> = s
            .bots
            .items
            .iter()
            .filter(|item| statuses.contains(&item.status))
            .collect();
        if items.is_empty() {
            continue;
        }
        list = list.child(
            row()
                .gap(6.0)
                .items_center()
                .pt(8.0)
                .pb(2.0)
                .px(6.0)
                .child(theme::txt(&label.to_uppercase(), T11ST, ink.muted))
                .child(theme::txt(&items.len().to_string(), T11, ink.muted)),
        );
        for item in items {
            let number = item.number;
            let active = s.bots.selected_item == Some(number);
            let mut item_row = row()
                .key(format!("item:{number}"))
                .w_full()
                .h(30.0)
                .px(6.0)
                .gap(8.0)
                .items_center()
                .radius(6.0)
                .role("button")
                .label(&item.title)
                .hover(ink.text.alpha(0.06))
                .press(ink.text.alpha(0.10))
                .on_press(move |s: &mut State| state::open_item(s, number));
            if active {
                item_row = item_row.fill(ink.text.alpha(0.08));
            }
            let closed = matches!(item.status, ItemStatus::Done | ItemStatus::Cancelled);
            item_row = item_row
                .child(
                    el().size(6.0, 6.0)
                        .radius(3.0)
                        .fill(status_color(item.status, ink)),
                )
                .child(theme::txt(&format!("#{}", item.number), T11, ink.muted))
                .child(
                    theme::txt(&item.title, T12, if closed { ink.muted } else { ink.text })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                );
            list = list.child(item_row);
        }
    }
    list
}

fn detail(s: &State, ink: &Ink) -> El {
    let mut column = col()
        .key("bot-item-detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .gap(12.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if let Some(form) = &s.bots.item_form {
        column = column.child(item_form(s, ink, form));
    }
    let Some(detail) = &s.bots.item_detail else {
        if s.bots.item_form.is_some() {
            return column;
        }
        return column
            .gap(4.0)
            .child(theme::txt("Select an item", T14M, ink.text))
            .child(theme::txt(
                "Its description, done-means, and comments appear here.",
                T12,
                ink.muted,
            ));
    };
    column.child(item_card(s, detail, ink))
}

#[derive(Clone, Copy)]
enum ItemField {
    Title,
    Description,
    DoneMeans,
}

fn item_text(s: &mut State, which: ItemField) -> &mut rune::edit::TextEdit {
    let form = s.bots.item_form.as_mut().expect("an item form");
    match which {
        ItemField::Title => &mut form.title,
        ItemField::Description => &mut form.description,
        ItemField::DoneMeans => &mut form.done_means,
    }
}

fn item_form(s: &State, ink: &Ink, form: &state::ItemForm) -> El {
    let kit = &s.editor.kit;
    let area = |edit: &rune::edit::TextEdit, placeholder: &'static str, which: ItemField| {
        rune_kit::TextArea::new(edit)
            .placeholder(placeholder)
            .width(None)
            .auto_grow(2, 5)
            .on_edit(move |s: &mut State| item_text(s, which))
            .build(kit)
    };
    col()
        .key("bot-item-form")
        .w_full()
        .gap(8.0)
        .padding(14.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(theme::txt("New item", T12M, ink.text))
        .child(
            rune_kit::TextInput::new(&form.title)
                .placeholder("Title")
                .width(None)
                .on_edit(|s: &mut State| item_text(s, ItemField::Title))
                .build(kit),
        )
        .child(area(
            &form.description,
            "Description (optional)",
            ItemField::Description,
        ))
        .child(area(
            &form.done_means,
            "Done means (optional)",
            ItemField::DoneMeans,
        ))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| s.bots.item_form = None)
                        .build(kit),
                )
                .child(
                    Button::new("Add item")
                        .variant(ButtonVariant::Submit)
                        .disabled(form.title.text.trim().is_empty())
                        .on_press(|s: &mut State| state::add_item(s))
                        .build(kit),
                ),
        )
}

fn item_card(s: &State, detail: &BotItemDetail, ink: &Ink) -> El {
    let kit = &s.editor.kit;
    let item = &detail.item;
    let number = item.number;
    let open = !matches!(item.status, ItemStatus::Done | ItemStatus::Cancelled);
    let mut heading = row().w_full().gap(12.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(6.0)
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(theme::txt(&format!("#{}", item.number), T12M, ink.muted))
                    .child(crate::bots::chip(
                        status_label(item.status),
                        status_color(item.status, ink),
                    )),
            )
            .child(theme::txt(&item.title, T14M, ink.text).w_full().wrap()),
    );
    if open {
        heading = heading.child(
            row()
                .gap(6.0)
                .child(
                    Button::new("Cancel item")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            state::set_item_status(s, number, ItemStatus::Cancelled)
                        })
                        .build(kit),
                )
                .child(
                    Button::new("Mark done")
                        .icon(&theme::CHECK)
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut State| {
                            state::set_item_status(s, number, ItemStatus::Done)
                        })
                        .build(kit),
                ),
        );
    }
    let mut card = col()
        .w_full()
        .gap(14.0)
        .padding(16.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(heading);
    if !item.description.is_empty() {
        card = card.child(theme::txt(&item.description, T12, ink.text).w_full().wrap());
    }
    if !item.done_means.is_empty() {
        card = card.child(
            col()
                .w_full()
                .gap(4.0)
                .child(theme::txt("DONE MEANS", T11ST, ink.muted))
                .child(theme::txt(&item.done_means, T12, ink.text).w_full().wrap()),
        );
    }
    let comments: Vec<_> = detail
        .events
        .iter()
        .filter(|event| event.kind == ItemEventKind::Comment)
        .collect();
    card = card.child(el().w_full().h(1.0).fill(ink.border)).child(
        row()
            .gap(6.0)
            .items_center()
            .child(theme::txt("Comments", T12M, ink.text))
            .child(theme::txt(&comments.len().to_string(), T11, ink.muted)),
    );
    if comments.is_empty() {
        card = card.child(theme::txt("No comments yet.", T11, ink.muted));
    }
    let bot_name = s
        .bots
        .selected_entry()
        .map_or("Bot", |entry| entry.bot.name.as_str());
    for event in comments {
        let author = match event.author {
            Author::Owner => "You",
            Author::Bot => bot_name,
        };
        card = card.child(
            col()
                .w_full()
                .gap(2.0)
                .pl(10.0)
                .border_sides([0.0, 0.0, 0.0, 2.0], ink.border)
                .child(theme::txt(author, T11M, ink.muted))
                .child(theme::txt(&event.body, T12, ink.text).w_full().wrap()),
        );
    }
    card.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                rune_kit::TextInput::new(&s.bots.item_comment)
                    .placeholder("Add a comment")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.bots.item_comment)
                    .build(kit)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Comment")
                    .variant(ButtonVariant::Outline)
                    .disabled(s.bots.item_comment.text.trim().is_empty())
                    .on_press(move |s: &mut State| state::comment_item(s, number))
                    .build(kit),
            ),
    )
}

fn status_color(status: ItemStatus, ink: &Ink) -> rune::Color {
    match status {
        ItemStatus::NeedsYou => ink.warning,
        ItemStatus::InProgress => ink.accent,
        ItemStatus::Done => ink.success,
        ItemStatus::Planned | ItemStatus::Waiting | ItemStatus::Cancelled => ink.muted,
    }
}
