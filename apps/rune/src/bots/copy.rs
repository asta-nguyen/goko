//! Copying from a chat: a reply's text selects like a document (Ctrl+C or
//! Cmd+C copies the Markdown it came from), and a Copy button on each reply
//! and each code block puts its raw text on the clipboard.

use rune::{El, Tx, el, row};
use rune_kit::{CodeFrame, Kit, Markdown, glyphs};

use crate::State;
use crate::theme::{self, Ink};

/// A reply's Markdown, selectable, with a Copy button on each code block.
pub(crate) fn reply_markdown(text: &str, streaming: bool, ink: &Ink, kit: &Kit) -> El {
    let ink = *ink;
    Markdown::new(text)
        .streaming(streaming)
        .selectable(true)
        .copy_source(true)
        .on_link_tx(super::links::open)
        .code_frame(move |card, code| code_frame(card, code, &ink))
        .build(kit)
}

fn code_frame(card: El, code: &CodeFrame<'_>, ink: &Ink) -> El {
    let mut frame = el().w_full().hover_group_focus().child(card);
    if !code.open {
        frame = frame.child(
            copy_button(ink, "Copy code", code.source.to_string())
                .key(format!("copy-code:{}", code.index))
                .pin(None, Some(6.0), Some(6.0), None),
        );
    }
    frame
}

/// A reply's header with a Copy button at its right end, shown while the
/// pointer is over the reply or keyboard focus is in it. The reply around it
/// carries the hover group.
pub(crate) fn header_with_copy(header: El, text: &str, ink: &Ink) -> El {
    row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(header.grow(1.0).min_w(0.0))
        .child(copy_button(ink, "Copy message", text.to_string()))
}

fn copy_button(ink: &Ink, label: &'static str, text: String) -> El {
    el().size(24.0, 24.0)
        .center()
        .radius(6.0)
        .fill(ink.panel)
        .hover(ink.text.alpha(0.10))
        .press(ink.text.alpha(0.16))
        .press_scale(0.92)
        .group_opacity(0.0, 1.0)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(theme::ic(&glyphs::COPY, 13.0, ink.muted).group_color(ink.text))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.copy(text.clone());
            s.notice = Some("Copied to clipboard".into());
        })
}
