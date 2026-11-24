//! The Home tab: items grouped by status, the selected item's comments, and
//! the owner's New item, Comment, Close, and Cancel actions.

use protocol::bot::{BotItem, BotItemDetail, ItemEventKind, ItemStatus};
use rune::{El, ScrollSpec, col, row};

use crate::State;
use crate::bots::state;
use crate::theme::{self, Ink, T11, T11M, T12, T12M, T14M};

pub fn view(s: &State, ink: &Ink) -> El {
    let mut column = col()
        .key("bots-home")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0);
    column = column.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .child(theme::txt("Items", T12M, ink.text))
            .child(
                crate::bots::small_button("New item", ink).on_press(|s: &mut State| {
                    s.bots.item_form = Some(state::ItemForm::default());
                }),
            ),
    );
    if let Some(error) = &s.bots.error {
        column = column.child(theme::txt(error, T11, ink.danger));
    }
    let body = row()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(12.0)
        .child(item_list(s, ink))
        .child(detail(s, ink));
    column.child(body)
}

fn item_list(s: &State, ink: &Ink) -> El {
    let mut list = col()
        .key("bot-items")
        .w(300.0)
        .h_full()
        .min_h(0.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if s.bots.items.is_empty() {
        return list
            .child(theme::txt("No items yet.", T14M, ink.text))
            .child(theme::txt(
                "The bot adds items with gokoc; you can add one here.",
                T12,
                ink.muted,
            ));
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
            theme::txt(&label.to_uppercase(), T11M, ink.muted)
                .pt(6.0)
                .pb(2.0),
        );
        for item in items {
            let number = item.number;
            let active = s.bots.selected_item == Some(number);
            let mut item_row = row()
                .key(format!("item:{number}"))
                .w_full()
                .h(28.0)
                .px(6.0)
                .gap(6.0)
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
            item_row = item_row
                .child(theme::txt(&format!("#{}", item.number), T11, ink.muted))
                .child(theme::txt(&item.title, T12, ink.text));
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
        .gap(8.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if let Some(form) = &s.bots.item_form {
        let mut card = col()
            .w_full()
            .gap(6.0)
            .padding(10.0)
            .radius(8.0)
            .border(1.0, ink.border)
            .fill(ink.panel)
            .child(theme::txt("New item", T12M, ink.text))
            .child(item_field(s, &form.title, "Title", ItemField::Title))
            .child(item_field(
                s,
                &form.description,
                "Description (optional)",
                ItemField::Description,
            ))
            .child(item_field(
                s,
                &form.done_means,
                "Done means (optional)",
                ItemField::DoneMeans,
            ))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        crate::bots::small_button("Add item", ink)
                            .on_press(|s: &mut State| state::add_item(s)),
                    )
                    .child(
                        crate::bots::small_button("Cancel", ink)
                            .on_press(|s: &mut State| s.bots.item_form = None),
                    ),
            );
        if form.title.text.trim().is_empty() {
            card = card.child(theme::txt("A title is required.", T11, ink.muted));
        }
        column = column.child(card);
    }
    let Some(detail) = &s.bots.item_detail else {
        return column
            .child(theme::txt("Select an item", T14M, ink.text))
            .child(theme::txt(
                "Its description, done-means, and comments appear here.",
                T12,
                ink.muted,
            ));
    };
    column = column.child(item_card(s, detail, ink));
    column
}

#[derive(Clone, Copy)]
enum ItemField {
    Title,
    Description,
    DoneMeans,
}

fn item_field(
    s: &State,
    edit: &rune::edit::TextEdit,
    placeholder: &'static str,
    which: ItemField,
) -> El {
    rune_kit::TextInput::new(edit)
        .placeholder(placeholder)
        .width(Some(400.0))
        .on_edit(move |s: &mut State| {
            let form = s.bots.item_form.as_mut().expect("an item form");
            match which {
                ItemField::Title => &mut form.title,
                ItemField::Description => &mut form.description,
                ItemField::DoneMeans => &mut form.done_means,
            }
        })
        .build(&s.editor.kit)
}

fn item_card(s: &State, detail: &BotItemDetail, ink: &Ink) -> El {
    let item = &detail.item;
    let number = item.number;
    let mut card = col()
        .w_full()
        .gap(6.0)
        .padding(12.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .fill(ink.panel)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(theme::txt(&format!("#{}", item.number), T12M, ink.muted))
                .child(theme::txt(&item.title, T14M, ink.text))
                .child(theme::txt(
                    item.status.as_str(),
                    T12,
                    status_color(item.status, ink),
                )),
        );
    if !item.description.is_empty() {
        card = card.child(theme::txt(&item.description, T12, ink.text));
    }
    if !item.done_means.is_empty() {
        card = card.child(theme::txt(
            &format!("Done means: {}", item.done_means),
            T12,
            ink.muted,
        ));
    }
    let comments: Vec<_> = detail
        .events
        .iter()
        .filter(|event| event.kind == ItemEventKind::Comment)
        .collect();
    if comments.is_empty() {
        card = card.child(theme::txt("No comments yet.", T11, ink.muted));
    } else {
        for event in comments {
            card = card.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(theme::txt(
                        &format!("{}:", event.author.as_str()),
                        T11M,
                        ink.muted,
                    ))
                    .child(theme::txt(&event.body, T12, ink.text)),
            );
        }
    }
    card = card.child(
        rune_kit::TextInput::new(&s.bots.item_comment)
            .placeholder("Comment")
            .width(Some(400.0))
            .on_edit(|s: &mut State| &mut s.bots.item_comment)
            .build(&s.editor.kit),
    );
    card.child(
        row()
            .gap(6.0)
            .child(
                crate::bots::small_button("Comment", ink)
                    .on_press(move |s: &mut State| state::comment_item(s, number)),
            )
            .child(
                crate::bots::small_button("Close", ink).on_press(move |s: &mut State| {
                    state::set_item_status(s, number, ItemStatus::Done)
                }),
            )
            .child(
                crate::bots::small_button("Cancel", ink).on_press(move |s: &mut State| {
                    state::set_item_status(s, number, ItemStatus::Cancelled)
                }),
            ),
    )
}

fn status_color(status: ItemStatus, ink: &Ink) -> rune::Color {
    match status {
        ItemStatus::NeedsYou => ink.warning,
        ItemStatus::InProgress => ink.accent,
        ItemStatus::Done => ink.success,
        ItemStatus::Cancelled => ink.muted,
        _ => ink.muted,
    }
}
