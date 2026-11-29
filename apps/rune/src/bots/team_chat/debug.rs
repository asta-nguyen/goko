//! The Debug page: what a thread did, what each turn cost, and the persisted
//! transcripts behind its posts, in a form the owner can copy for support.
//!
//! Wide windows read as an inspector: a metadata rail on the left, the thread's
//! posts and runs on the right. Narrow windows stack the rail above the feed.
//! Neither uses boxes; sections are named in small caps and separated by space.

use std::collections::{BTreeMap, HashSet};

use protocol::bot::{BotMessage, BotUsage};
use protocol::team::{
    BotTeamRun, TeamPost, TeamPostKind, TeamPostStatus, TeamRunStatus, TeamThreadDetail,
};
use rune::{Cx, El, ScrollSpec, Tx, col, el, row};
use rune_kit::{Button, ButtonVariant, ControlSize};

use super::{TeamPane, Transcript, threads};
use crate::State;
use crate::bots::{avatar, chat as bot_chat, chip, usage_text};
use crate::theme::{self, Ink, T10_SUB, T11, T11M, T11ST, T12, T12M, T14M};

pub(super) fn view(s: &State, ink: &Ink, cx: &Cx<State>) -> El {
    let chat = &s.bots.teams.thread;
    let Some(detail) = &chat.detail else {
        return col()
            .key("team-debug")
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(theme::txt("Open a thread to inspect it.", T12, ink.muted));
    };
    let wide = cx
        .layout_with("team-body", |rect| rect[2] >= 640.0)
        .unwrap_or(false);
    let kit = &s.editor.kit;
    let thread = &detail.thread;
    let id = thread.id.clone();
    let payload = serde_json::to_string_pretty(detail)
        .unwrap_or_else(|_| "{\"error\":\"the thread could not be encoded\"}".into());

    let mut page = col()
        .key("team-debug")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(20.0)
        .gap(16.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    page = page.child(
        row()
            .w_full()
            .items_start()
            .justify_between()
            .gap(12.0)
            .flex_wrap()
            .child(
                col()
                    .grow(1.0)
                    .min_w(200.0)
                    .gap(2.0)
                    .child(theme::txt(&thread.title, T14M, ink.text).truncate())
                    .child(
                        theme::txt(&subtitle(s, detail), T11, ink.muted)
                            .w_full()
                            .wrap(),
                    ),
            )
            .child(
                row()
                    .gap(4.0)
                    .flex_wrap()
                    .child(
                        Button::new("Back to chat")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .icon(&theme::CHEVRON_LEFT)
                            .on_press(|s: &mut State| s.bots.teams.pane = TeamPane::Chat)
                            .build(kit)
                            .key("thread-debug-back"),
                    )
                    .child(
                        Button::new("Copy ID")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .icon(&theme::COPY)
                            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                                tx.copy(id.clone());
                                s.notice = Some("Thread ID copied".into());
                            })
                            .build(kit)
                            .key("thread-debug-copy-id"),
                    )
                    .child(
                        Button::new("Copy JSON")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .icon(&theme::FILE_DOWN)
                            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                                tx.copy(payload.clone());
                                s.notice = Some("Thread debug copied".into());
                            })
                            .build(kit)
                            .key("thread-debug-copy-json"),
                    ),
            ),
    );

    let facts = if wide {
        facts_rail(s, ink, detail)
    } else {
        facts_strip(s, ink, detail)
    };
    let feed = col()
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(20.0)
        .child(posts_section(s, ink, &detail.posts));
    let feed = if detail.runs.is_empty() {
        feed
    } else {
        feed.child(runs_section(ink, &detail.runs))
    };

    page = if wide {
        page.child(rule(ink)).child(
            row()
                .w_full()
                .gap(24.0)
                .items_start()
                .child(col().w(210.0).shrink().child(facts))
                .child(feed),
        )
    } else {
        page.child(rule(ink))
            .child(facts)
            .child(usage_block(ink, &detail.posts, false))
            .child(feed)
    };
    page
}

fn subtitle(s: &State, detail: &TeamThreadDetail) -> String {
    let thread = &detail.thread;
    let project = super::team_thread_project::label(s, thread.project_id.as_deref());
    format!(
        "{project} · {} · {} posts",
        threads::relative_time(thread.updated_at, s.now_ms),
        detail.posts.len()
    )
}

fn facts_rail(s: &State, ink: &Ink, detail: &TeamThreadDetail) -> El {
    let thread = &detail.thread;
    let project = super::team_thread_project::label(s, thread.project_id.as_deref());
    let mut rail = col().w_full().gap(18.0);
    let mut identity = col().w_full().gap(12.0);
    identity = identity.child(copy_value(
        ink,
        "THREAD ID",
        &thread.id,
        &short(&thread.id),
        "Copy thread ID",
        "thread-debug-id",
    ));
    identity = identity.child(copy_value(
        ink,
        "TEAM ID",
        &thread.team_id,
        &short(&thread.team_id),
        "Copy team ID",
        "thread-debug-team",
    ));
    identity = identity.child(value(ink, "PROJECT", &project)).child(value(
        ink,
        "UPDATED",
        &threads::relative_time(thread.updated_at, s.now_ms),
    ));
    rail = rail.child(section(ink, "Thread", identity));
    rail = rail.child(usage_block(ink, &detail.posts, true));
    rail
}

/// Narrow windows show the same facts as one wrapping strip instead of a tall
/// rail, so the values sit beside each other rather than under a wide gap.
fn facts_strip(s: &State, ink: &Ink, detail: &TeamThreadDetail) -> El {
    let thread = &detail.thread;
    let project = super::team_thread_project::label(s, thread.project_id.as_deref());
    row()
        .w_full()
        .gap(20.0)
        .flex_wrap()
        .child(col().w(150.0).child(copy_value(
            ink,
            "THREAD ID",
            &thread.id,
            &short(&thread.id),
            "Copy thread ID",
            "thread-debug-id",
        )))
        .child(col().w(150.0).child(copy_value(
            ink,
            "TEAM ID",
            &thread.team_id,
            &short(&thread.team_id),
            "Copy team ID",
            "thread-debug-team",
        )))
        .child(col().w(150.0).child(value(ink, "PROJECT", &project)))
        .child(col().w(120.0).child(value(
            ink,
            "UPDATED",
            &threads::relative_time(thread.updated_at, s.now_ms),
        )))
}

fn value(ink: &Ink, label: &str, text: &str) -> El {
    col()
        .gap(2.0)
        .child(theme::txt(label, T10_SUB, ink.muted))
        .child(theme::txt(text, T12, ink.text).wrap())
}

/// A labelled value the owner can copy by pressing the row.
fn copy_value(ink: &Ink, label: &str, value: &str, shown: &str, action: &str, key: &str) -> El {
    let copy = value.to_owned();
    let notice = action.to_owned();
    col()
        .key(key)
        .w_full()
        .gap(2.0)
        .radius(6.0)
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .role("button")
        .label(action)
        .help(action)
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.copy(copy.clone());
            s.notice = Some(notice.clone());
        })
        .child(theme::txt(label, T10_SUB, ink.muted))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    theme::txt(shown, T11M, ink.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(theme::ic(&theme::COPY, 11.0, ink.muted)),
        )
}

fn usage_block(ink: &Ink, posts: &[TeamPost], wide: bool) -> El {
    let mut seen = HashSet::new();
    let mut totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut turns: Vec<(&str, &BotUsage)> = Vec::new();
    for post in posts {
        let (Some(chat_id), Some(usage)) = (post.chat_id.as_deref(), post.usage.as_ref()) else {
            continue;
        };
        if !seen.insert(chat_id) {
            continue;
        }
        if let Some(cost) = &usage.cost {
            *totals.entry(cost.currency.clone()).or_default() += cost.amount;
        }
        turns.push((post.name.as_str(), usage));
    }
    let mut body = col().w_full().gap(12.0);
    if turns.is_empty() {
        return section(
            ink,
            "Usage",
            theme::txt("No agent has reported context yet.", T11, ink.muted).wrap(),
        );
    }
    let mut line = if wide {
        row().w_full().gap(18.0).flex_wrap()
    } else {
        row().w_full().gap(24.0).flex_wrap()
    };
    if let Some((_, latest)) = turns.last() {
        line = line.child(value(
            ink,
            "LATEST CONTEXT",
            &format!("{} / {}", count(latest.used), count(latest.size)),
        ));
    }
    line = line.child(value(ink, "CHATS", &turns.len().to_string()));
    if totals.is_empty() {
        line = line.child(value(ink, "COST", "not reported"));
    }
    for (currency, amount) in &totals {
        let text = if currency == "USD" {
            format!("${amount:.2}")
        } else {
            format!("{amount:.2} {currency}")
        };
        line = line.child(value(ink, "COST", &text));
    }
    body = body.child(line);
    if turns.len() > 1 {
        let mut list = col().w_full().gap(3.0);
        for (name, usage) in &turns {
            list = list.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(theme::txt(name, T11, ink.muted).w(56.0).truncate())
                    .child(
                        theme::txt(&usage_text(usage), T11, ink.muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    ),
            );
        }
        body = body.child(list);
    }
    section(ink, "Usage", body)
}

fn posts_section(s: &State, ink: &Ink, posts: &[TeamPost]) -> El {
    let mut list = col().w_full().gap(18.0);
    if posts.is_empty() {
        list = list.child(theme::txt("No posts yet.", T12, ink.muted));
    }
    for post in posts.iter().rev() {
        list = list.child(post_row(s, ink, post));
    }
    section(ink, "Posts", list)
}

fn post_row(s: &State, ink: &Ink, post: &TeamPost) -> El {
    let mut content = col().w_full().grow(1.0).min_w(0.0).gap(4.0);
    let mut head = row()
        .w_full()
        .gap(7.0)
        .items_center()
        .child(theme::txt(&format!("#{}", post.seq), T11, ink.muted))
        .child(theme::txt(&post.name, T12M, ink.text).min_w(0.0).truncate())
        .child(chip(
            status_label(post.status),
            status_tone(ink, post.status),
        ))
        .child(
            theme::txt(
                &threads::relative_time(post.created_at, s.now_ms),
                T11,
                ink.muted,
            )
            .grow(1.0)
            .min_w(0.0)
            .wrap(),
        );
    if post.kind == TeamPostKind::System {
        head = head.child(theme::txt("system", T11, ink.muted));
    }
    content = content.child(head);
    if !post.text.trim().is_empty() {
        content = content.child(theme::txt(&post.text, T12, ink.text).w_full().wrap());
    }
    let mut meta = row().w_full().gap(4.0).items_center().flex_wrap();
    if let Some(chat_id) = post.chat_id.clone() {
        meta = meta.child(meta_chip(
            s,
            &format!("chat {}", short(&chat_id)),
            chat_id.clone(),
            "Copy chat ID",
            format!("thread-debug-chat:{chat_id}"),
        ));
    }
    if let Some(run_id) = post.run_id.clone() {
        meta = meta.child(meta_chip(
            s,
            &format!("run {}", short(&run_id)),
            run_id.clone(),
            "Copy run ID",
            format!("thread-debug-run:{run_id}"),
        ));
    }
    if let (Some(chat_id), Some(bot_id)) = (post.chat_id.clone(), post.bot_id.clone()) {
        let toggle_chat = chat_id.clone();
        let toggle_bot = bot_id.clone();
        let open = s
            .bots
            .teams
            .thread
            .transcripts
            .get(&chat_id)
            .is_some_and(|transcript| transcript.open);
        meta = meta.child(
            Button::new("Transcript")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .icon(if open {
                    &theme::CHEVRON_DOWN
                } else {
                    &theme::CHEVRON_RIGHT
                })
                .expanded(open)
                .on_press(move |s: &mut State| {
                    super::toggle_transcript(s, toggle_bot.clone(), toggle_chat.clone());
                })
                .build(&s.editor.kit)
                .key(format!("thread-debug-transcript:{chat_id}")),
        );
        content = content.child(meta);
        if open && let Some(transcript) = s.bots.teams.thread.transcripts.get(&chat_id) {
            content = content.child(transcript_view(ink, transcript));
        }
    } else {
        content = content.child(meta);
    }
    row()
        .key(format!("thread-debug-post:{}", post.id))
        .w_full()
        .gap(10.0)
        .items_start()
        .child(post_avatar(ink, post))
        .child(content)
}

fn post_avatar(ink: &Ink, post: &TeamPost) -> El {
    if post.kind == TeamPostKind::Owner {
        return el()
            .size(22.0, 22.0)
            .radius(11.0)
            .center()
            .fill(ink.text.alpha(0.10))
            .child(theme::txt("Y", T11M, ink.muted));
    }
    avatar(ink, post.bot_id.as_deref(), &post.name, 22.0)
}

/// A small copyable ID beside a post; the label names what it is so the value
/// does not read as a random string.
fn meta_chip(s: &State, text: &str, value: String, action: &str, key: String) -> El {
    let notice = action.to_owned();
    Button::new(text)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .help(action)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            tx.copy(value.clone());
            s.notice = Some(notice.clone());
        })
        .build(&s.editor.kit)
        .key(key)
}

fn transcript_view(ink: &Ink, transcript: &Transcript) -> El {
    let mut body = col()
        .key("thread-debug-transcript")
        .w_full()
        .gap(6.0)
        .pl(10.0)
        .border_sides([2.0, 0.0, 0.0, 0.0], ink.border);
    if transcript.loading {
        return body.child(theme::txt("Loading transcript…", T11, ink.muted));
    }
    if let Some(error) = &transcript.error {
        return body.child(theme::txt(error, T11, ink.danger).wrap());
    }
    if transcript.messages.is_empty() {
        return body.child(theme::txt(
            "This chat has no saved messages.",
            T11,
            ink.muted,
        ));
    }
    for message in &transcript.messages {
        body = body.child(message_row(ink, message));
    }
    if transcript.has_more {
        body = body.child(theme::txt(
            "Older messages are not shown. Copy JSON keeps the thread, not this transcript.",
            T11,
            ink.muted,
        ));
    }
    body
}

fn message_row(ink: &Ink, message: &BotMessage) -> El {
    let role = match message.role {
        protocol::bot::MessageRole::User => "you",
        protocol::bot::MessageRole::Assistant => "agent",
        protocol::bot::MessageRole::System => "system",
    };
    let text = bot_chat::body_text(message)
        .or_else(|| {
            message
                .body
                .get("title")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| message.body.to_string());
    col()
        .w_full()
        .gap(1.0)
        .child(
            row()
                .gap(6.0)
                .child(theme::txt(role, T10_SUB, ink.muted))
                .child(theme::txt(message.kind.as_str(), T10_SUB, ink.muted))
                .child(theme::txt(&format!("#{}", message.seq), T10_SUB, ink.muted)),
        )
        .child(
            theme::txt(&excerpt(&text, 1200), T11, ink.text)
                .w_full()
                .wrap(),
        )
}

fn runs_section(ink: &Ink, runs: &[BotTeamRun]) -> El {
    let mut list = col().w_full().gap(6.0);
    for run in runs {
        let mut text = format!("base {}", short(&run.base_sha));
        if let Some(candidate) = &run.candidate {
            text.push_str(&format!(" · candidate {}", short(&candidate.sha)));
        }
        list = list.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .flex_wrap()
                .child(chip(run_status(run.status), run_tone(ink, run.status)))
                .child(theme::txt(&short(&run.id), T11M, ink.muted))
                .child(
                    theme::txt(&text, T11, ink.muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }
    section(ink, "Runs", list)
}

fn section(ink: &Ink, title: &str, body: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(theme::txt(&title.to_uppercase(), T11ST, ink.muted))
        .child(body)
}

fn rule(ink: &Ink) -> El {
    el().w_full().h(1.0).fill(ink.border)
}

fn status_label(status: TeamPostStatus) -> &'static str {
    match status {
        TeamPostStatus::Done => "done",
        TeamPostStatus::Running => "running",
        TeamPostStatus::Error => "error",
        TeamPostStatus::Interrupted => "interrupted",
        TeamPostStatus::Cancelled => "cancelled",
    }
}

fn status_tone(ink: &Ink, status: TeamPostStatus) -> rune::Color {
    match status {
        TeamPostStatus::Done => ink.success,
        TeamPostStatus::Running => ink.accent,
        TeamPostStatus::Error => ink.danger,
        TeamPostStatus::Interrupted | TeamPostStatus::Cancelled => ink.warning,
    }
}

fn run_status(status: TeamRunStatus) -> &'static str {
    match status {
        TeamRunStatus::Preparing => "preparing",
        TeamRunStatus::Running => "running",
        TeamRunStatus::NeedsYou => "needs you",
        TeamRunStatus::Stopping => "stopping",
        TeamRunStatus::Interrupted => "interrupted",
        TeamRunStatus::ReadyForReview => "ready for review",
        TeamRunStatus::Accepted => "accepted",
        TeamRunStatus::Cancelled => "cancelled",
    }
}

fn run_tone(ink: &Ink, status: TeamRunStatus) -> rune::Color {
    match status {
        TeamRunStatus::Running | TeamRunStatus::Preparing => ink.accent,
        TeamRunStatus::NeedsYou | TeamRunStatus::Stopping => ink.warning,
        TeamRunStatus::ReadyForReview | TeamRunStatus::Accepted => ink.success,
        TeamRunStatus::Interrupted | TeamRunStatus::Cancelled => ink.danger,
    }
}

fn count(tokens: u64) -> String {
    if tokens < 1000 {
        format!("{tokens}")
    } else {
        format!("{}k", tokens / 1000 + u64::from(tokens % 1000 >= 500))
    }
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn excerpt(text: &str, cap: usize) -> String {
    if text.chars().count() <= cap {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(cap).collect();
    out.push('…');
    out
}
