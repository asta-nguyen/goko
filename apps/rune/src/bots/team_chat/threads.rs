//! Thread and draft navigation for wide and compact team views.

use protocol::team::{TeamRunStatus, TeamThread};
use rune::{El, ScrollSpec, col, el, row};
use rune_kit::{Button, ButtonVariant};

use super::{Choice, TeamPane, load_threads, resume_draft, select_thread, team_runs};
use crate::State;
use crate::bots::team_thread_project;
use crate::theme::{self, Ink, T11, T12M};

pub(super) fn column(s: &State, ink: &Ink) -> El {
    col()
        .key("team-threads")
        .w(220.0)
        .h_full()
        .min_h(0.0)
        .gap(4.0)
        .child(list(s, ink).grow(1.0).min_h(0.0))
        .child(row().padding(8.0).child(history(s)))
}

pub(super) fn toolbar(s: &State, ink: &Ink) -> El {
    let expanded = s.bots.teams.pane == TeamPane::Chat && s.bots.teams.thread.show_threads;
    row()
        .w_full()
        .px(20.0)
        .py(4.0)
        .gap(8.0)
        .flex_wrap()
        .border(1.0, ink.border)
        .child(
            Button::new(if expanded { "Back to chat" } else { "Threads" })
                .variant(ButtonVariant::Outline)
                .expanded(expanded)
                .on_press(move |s: &mut State| {
                    s.bots.teams.thread.show_threads = !expanded;
                    s.bots.teams.pane = TeamPane::Chat;
                })
                .build(&s.editor.kit),
        )
        .child(history(s))
}

fn history(s: &State) -> El {
    Button::new("Task history")
        .variant(ButtonVariant::Ghost)
        .icon(&theme::ROWS_2)
        .expanded(s.bots.teams.pane == TeamPane::History)
        .on_press(team_runs::open_history)
        .build(&s.editor.kit)
        .key("team-task-history")
}

pub(super) fn list(s: &State, ink: &Ink) -> El {
    let chat = &s.bots.teams.thread;
    let mut list = col().w_full().gap(2.0).padding(8.0);
    for draft in
        chat.saved_drafts.iter().rev().filter(|draft| {
            draft.thread_id.is_none() && Some(&draft.team_id) == chat.team_id.as_ref()
        })
    {
        let id = draft.id;
        let project = match draft.choice {
            Choice::Unchosen if s.daemon.supports_team_thread_projects() => "Choose project".into(),
            _ => team_thread_project::label(s, draft.choice.project()),
        };
        let label = format!("Draft: {project}");
        list = list.child(
            Button::new(&label)
                .label_with(move |font, color| {
                    rune::text(&label)
                        .font(font)
                        .color(color)
                        .max_w(170.0)
                        .truncate()
                })
                .variant(ButtonVariant::Ghost)
                .help(draft.text.text.chars().take(80).collect::<String>())
                .on_press(move |s: &mut State| resume_draft(s, id))
                .build(&s.editor.kit),
        );
    }
    if chat.threads.is_empty() {
        let text = if chat.threads_loading {
            "Loading threads…"
        } else {
            "No threads yet."
        };
        list = list.child(theme::txt(text, T11, ink.muted).w_full().wrap());
    } else {
        for thread in &chat.threads {
            list = list.child(thread_row(s, ink, thread));
        }
        if let Some(before) = chat.threads_next {
            list = list.child(
                Button::new("More threads")
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut State| load_threads(s, Some(before)))
                    .build(&s.editor.kit),
            );
        }
    }
    list.scroll(ScrollSpec {
        stick_bottom: false,
    })
}

fn thread_row(s: &State, ink: &Ink, thread: &TeamThread) -> El {
    let thread_id = thread.id.clone();
    let selected = s.bots.teams.thread.selected_thread.as_deref() == Some(thread.id.as_str());
    let subtitle = if s.daemon.supports_team_thread_projects() {
        team_thread_project::label(s, thread.project_id.as_deref())
    } else {
        relative_time(thread.updated_at, s.now_ms)
    };
    let mut item = row()
        .key(format!("thread:{}", thread.id))
        .w_full()
        .h(44.0)
        .px(6.0)
        .gap(8.0)
        .items_center()
        .radius(6.0)
        .role("button")
        .label(&thread.title)
        .help(&thread.title)
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .on_press(move |s: &mut State| select_thread(s, &thread_id));
    if selected {
        item = item.fill(ink.text.alpha(0.08));
    }
    item = item.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                theme::txt(&thread.title, T12M, ink.text)
                    .w_full()
                    .truncate(),
            )
            .child(theme::txt(&subtitle, T11, ink.muted).w_full().truncate()),
    );
    if let Some(dot) = thread_dot(s, ink, &thread.id) {
        item = item.child(dot);
    }
    item
}

fn thread_dot(s: &State, ink: &Ink, thread_id: &str) -> Option<El> {
    if s.bots.teams.thread.has_pending_permission(thread_id) {
        return Some(el().size(6.0, 6.0).radius(3.0).fill(ink.warning));
    }
    let color = match s.bots.teams.thread_status(thread_id)? {
        TeamRunStatus::Preparing | TeamRunStatus::Running | TeamRunStatus::Stopping => ink.accent,
        TeamRunStatus::NeedsYou => ink.warning,
        TeamRunStatus::ReadyForReview => ink.success,
        _ => return None,
    };
    Some(el().size(6.0, 6.0).radius(3.0).fill(color))
}

pub(super) fn relative_time(epoch_ms: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let elapsed = now_ms.saturating_sub(epoch_ms).max(0);
    if elapsed < MINUTE {
        return "just now".into();
    }
    if elapsed < HOUR {
        return format!("{}m", elapsed / MINUTE);
    }
    if elapsed < DAY {
        return format!("{}h", elapsed / HOUR);
    }
    use chrono::TimeZone;
    let local = chrono::Local.timestamp_millis_opt(epoch_ms).single();
    let Some(local) = local else {
        return "—".into();
    };
    if elapsed < 7 * DAY {
        local.format("%a").to_string()
    } else {
        local.format("%b %-d").to_string()
    }
}
