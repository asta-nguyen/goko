//! Every question goko asks before a step that deletes, discards or stops
//! something: one modal dialog over the whole window, built the same way
//! wherever it is asked.
//!
//! The dialog names the item in its title and shows its path under it, says
//! in plain words what the step does, puts the action on a red (or amber)
//! button on the right with Cancel beside it, and takes Escape and a press
//! outside as Cancel. Focus starts on Cancel. Return presses the action only
//! for a step that can be put back (Move to Trash, Reload); for one that
//! can't, it has to be pressed. Work that would be lost for good gets a
//! warning box and a checkbox that has to be ticked first.
//!
//! Each feature keeps its own state and wording and hands a [`Confirm`] to
//! [`pending`]; [`layer`] mounts the one that is open above the app, last,
//! so nothing drawn after it can cover it or take its presses.

use std::rc::Rc;

use rune::{El, Tx, col, row};
use rune_kit::ButtonVariant;

use crate::State;
use crate::theme::{self, T12, T12M};

/// What a button or the checkbox does.
pub type Act = Rc<dyn Fn(&mut State, &mut Tx)>;

/// What Cancel, Escape and a press outside the dialog do.
pub type Dismiss = Rc<dyn Fn(&mut State)>;

pub fn act(f: impl Fn(&mut State) + 'static) -> Act {
    Rc::new(move |s: &mut State, _: &mut Tx| f(s))
}

pub fn act_tx(f: impl Fn(&mut State, &mut Tx) + 'static) -> Act {
    Rc::new(f)
}

pub fn dismiss(f: impl Fn(&mut State) + 'static) -> Dismiss {
    Rc::new(f)
}

/// How a button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Deletes, discards or stops something.
    Danger,
    /// Replaces something the user can get back.
    Warning,
    /// The ordinary choice, such as Save.
    Primary,
    /// A second choice beside the action, such as Discard next to Save.
    Plain,
}

struct Choice {
    label: String,
    key: Option<String>,
    tone: Tone,
    enabled: bool,
    act: Act,
}

/// One confirmation. The last choice is the main action.
pub struct Confirm {
    key: String,
    title: String,
    detail: Option<String>,
    lines: Vec<String>,
    warning: Option<(String, String)>,
    ack: Option<(String, bool, Act)>,
    cancel: Dismiss,
    cancel_key: Option<String>,
    choices: Vec<Choice>,
    enter: bool,
}

impl Confirm {
    /// `key` names the dialog; `title` is the question, naming the item.
    pub fn new(key: impl Into<String>, title: impl Into<String>, cancel: Dismiss) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            detail: None,
            lines: Vec::new(),
            warning: None,
            ack: None,
            cancel,
            cancel_key: None,
            choices: Vec::new(),
            enter: false,
        }
    }

    /// The item's path or place, under the title.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A sentence on what the step does.
    pub fn line(mut self, line: impl Into<String>) -> Self {
        self.lines.push(line.into());
        self
    }

    /// A red box for what is lost for good: a short headline and a sentence.
    pub fn warning(mut self, headline: impl Into<String>, text: impl Into<String>) -> Self {
        self.warning = Some((headline.into(), text.into()));
        self
    }

    /// A checkbox that has to be ticked before a lossy step.
    pub fn ack(mut self, label: impl Into<String>, checked: bool, toggle: Act) -> Self {
        self.ack = Some((label.into(), checked, toggle));
        self
    }

    /// The Cancel button's key, for tests and for anything that finds it.
    pub fn cancel_key(mut self, key: impl Into<String>) -> Self {
        self.cancel_key = Some(key.into());
        self
    }

    /// Add a button, left to right; the last one added is the main action.
    pub fn choice(mut self, label: impl Into<String>, tone: Tone, act: Act) -> Self {
        self.choices.push(Choice {
            label: label.into(),
            key: None,
            tone,
            enabled: true,
            act,
        });
        self
    }

    /// The last button's key.
    pub fn key(mut self, key: impl Into<String>) -> Self {
        if let Some(c) = self.choices.last_mut() {
            c.key = Some(key.into());
        }
        self
    }

    /// Whether the last button can be pressed now.
    pub fn enabled(mut self, enabled: bool) -> Self {
        if let Some(c) = self.choices.last_mut() {
            c.enabled = enabled;
        }
        self
    }

    /// Return presses the main action. Only for a step that can be put back.
    pub fn enter_confirms(mut self) -> Self {
        self.enter = true;
        self
    }

    pub fn build(self, s: &State, layer: &mut Vec<El>) {
        let k = &s.editor.kit;
        let ink = &s.ink;
        let mut body = col().w_full().gap(12.0).px(16.0).pb(16.0);
        // The path sits in the body, where a long one wraps; the dialog's own
        // description line doesn't.
        if let Some(detail) = &self.detail {
            body = body.child(
                theme::txt(detail, T12, ink.muted)
                    .wrap()
                    .w_full()
                    .key("confirm-detail")
                    .mt(-8.0),
            );
        }
        if let Some((headline, text)) = &self.warning {
            body = body.child(
                col()
                    .key("confirm-warning")
                    .role("alert")
                    .w_full()
                    .gap(4.0)
                    .padding(10.0)
                    .radius(6.0)
                    .fill(ink.danger.alpha(0.10))
                    .border(1.0, ink.danger.alpha(0.35))
                    .child(theme::txt(headline, T12M, ink.text).wrap().w_full())
                    .child(theme::txt(text, T12, ink.muted).wrap().w_full()),
            );
        }
        for line in &self.lines {
            body = body.child(theme::txt(line, T12, ink.muted).wrap().w_full());
        }
        if let Some((label, checked, toggle)) = &self.ack {
            let toggle = toggle.clone();
            body = body.child(
                rune_kit::Checkbox::new(*checked)
                    .label(label.clone())
                    .on_toggle_tx(move |s: &mut State, tx: &mut Tx| toggle(s, tx))
                    .build(k)
                    .key("confirm-ack"),
            );
        }
        let cancel = self.cancel.clone();
        let mut buttons = row().w_full().gap(8.0).justify_end().child({
            let b = rune_kit::Button::new("Cancel")
                .on_press(move |s: &mut State| cancel(s))
                .build(k)
                .autofocus();
            match &self.cancel_key {
                Some(key) => b.key(key.clone()),
                None => b,
            }
        });
        let last = self.choices.len().saturating_sub(1);
        for (i, c) in self.choices.into_iter().enumerate() {
            let variant = match c.tone {
                Tone::Danger => ButtonVariant::Danger,
                Tone::Warning => ButtonVariant::Warning,
                Tone::Primary => ButtonVariant::Submit,
                Tone::Plain => ButtonVariant::Neutral,
            };
            let f = c.act;
            let mut b = rune_kit::Button::new(c.label)
                .variant(variant)
                .disabled(!c.enabled)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| f(s, tx))
                .build(k);
            if let Some(key) = c.key {
                b = b.key(key);
            }
            if i == last && self.enter && c.enabled {
                b = b.default_button();
            }
            buttons = buttons.child(b);
        }
        body = body.child(buttons);
        let cancel = self.cancel;
        rune_kit::Dialog::new(self.key, self.title)
            .open(true)
            .fit()
            .width(440.0)
            .on_close(move |s: &mut State| cancel(s))
            .child(body)
            .build(k, layer);
    }
}

/// The confirmation that is open, if any. Only one is asked at a time; the
/// order only matters if two were left open at once.
pub fn pending(s: &State) -> Option<Confirm> {
    crate::editor::workspace::guard_confirm(s)
        .or_else(|| crate::chrome::close_confirm(s))
        .or_else(|| crate::sidebar::removal_confirm(s))
        .or_else(|| crate::sidebar::workspace_remove_confirm(s))
        .or_else(|| crate::editor::files::confirm(s))
        .or_else(|| crate::editor::changes::confirm(s))
}

/// True while a confirmation is open: it owns the keyboard.
pub fn open(s: &State) -> bool {
    pending(s).is_some()
}

/// Mount the open confirmation above everything else.
pub fn layer(s: &State, layer: &mut Vec<El>) {
    if let Some(confirm) = pending(s) {
        confirm.build(s, layer);
    }
}

/// A section-only test view with the open confirmation mounted above it,
/// as the app's root does.
#[cfg(test)]
pub fn with_layer(s: &State, base: El) -> El {
    let mut overlays = Vec::new();
    layer(s, &mut overlays);
    rune_kit::root(base, overlays)
}

/// A file or folder name short enough for a title: long names keep their
/// start and end.
pub fn short(name: &str) -> String {
    const MAX: usize = 28;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MAX {
        return name.to_string();
    }
    let head: String = chars[..MAX / 2 - 1].iter().collect();
    let tail: String = chars[chars.len() - (MAX / 2 - 1)..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn short_keeps_short_names_and_cuts_the_middle_of_long_ones() {
        assert_eq!(short("guide.md"), "guide.md");
        let long = format!("{}.md", "a".repeat(80));
        let s = short(&long);
        assert!(s.chars().count() <= 28);
        assert!(s.starts_with("aaa") && s.ends_with(".md") && s.contains('…'));
    }
}
