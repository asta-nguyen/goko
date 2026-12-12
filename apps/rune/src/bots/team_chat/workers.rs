//! Read-only coordinator context in a team thread. Worker-origin text is never markdown.

use protocol::team::{
    TeamDispatch, TeamGate, TeamPreset, TeamTaskStatus, TeamThreadDetail, TeamWorker,
    TeamWorkerAction, TeamWorkerStatus,
};
use rune::{El, ScrollSpec, col, row};
use rune_kit::{Button, ButtonVariant};
use serde_json::Value;

use crate::State;
use crate::theme::{self, Ink, T11, T11M, T12, T12M};

pub(super) fn tasks(ink: &Ink, detail: &TeamThreadDetail) -> Option<El> {
    if detail.tasks.is_empty() {
        return None;
    }
    let mut list = col().w_full().min_w(0.0).gap(4.0);
    for task in &detail.tasks {
        let status = match task.status {
            TeamTaskStatus::Pending => "Pending",
            TeamTaskStatus::Ready => "Ready",
            TeamTaskStatus::Dispatched => "Dispatched",
            TeamTaskStatus::Completed => "Completed",
            TeamTaskStatus::Failed => "Failed",
            TeamTaskStatus::Blocked => "Blocked",
        };
        let color = match task.status {
            TeamTaskStatus::Completed => ink.success,
            TeamTaskStatus::Blocked | TeamTaskStatus::Failed => ink.warning,
            TeamTaskStatus::Dispatched => ink.accent,
            _ => ink.muted,
        };
        let mut label = format!("{} - {}", task.id, task.title);
        if !task.depends_on.is_empty() {
            label.push_str(&format!(" (after {})", task.depends_on.join(", ")));
        }
        let mut line = row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(
                theme::txt(&label, T11M, ink.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(theme::txt(status, T11, color));
        if let Some(reason) = &task.block_reason {
            line = line.child(
                theme::txt(reason, T11, ink.warning)
                    .max_w(180.0)
                    .min_w(0.0)
                    .truncate()
                    .help(reason),
            );
        }
        list = list.child(line);
    }
    Some(
        col()
            .key("team-tasks")
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .max_h(120.0)
            .px(20.0)
            .py(5.0)
            .gap(4.0)
            .child(theme::txt("Tasks", T11M, ink.muted))
            .child(list.max_h(92.0).min_h(0.0).scroll(ScrollSpec {
                stick_bottom: false,
            })),
    )
}

fn task_status(status: TeamTaskStatus, ink: &Ink) -> (&'static str, rune::Color) {
    match status {
        TeamTaskStatus::Pending => ("Pending", ink.muted),
        TeamTaskStatus::Ready => ("Ready", ink.muted),
        TeamTaskStatus::Dispatched => ("Dispatched", ink.accent),
        TeamTaskStatus::Completed => ("Completed", ink.success),
        TeamTaskStatus::Failed => ("Failed", ink.warning),
        TeamTaskStatus::Blocked => ("Blocked", ink.warning),
    }
}

/// The owner's read-only side panel: each task with who has it and where it
/// stands, then each worker with its state and how full its context is.
pub(super) fn panel(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
) -> Option<El> {
    if detail.tasks.is_empty() && detail.workers.is_empty() {
        return None;
    }
    let mut body = col().w_full().min_w(0.0).gap(6.0);
    if !detail.tasks.is_empty() {
        body = body.child(theme::txt("Tasks", T11M, ink.muted));
        for task in &detail.tasks {
            let (label, color) = task_status(task.status, ink);
            let assignee = detail
                .workers
                .iter()
                .rev()
                .find(|worker| worker.task_id == task.id)
                .map_or("Unassigned", |worker| worker_name(s, worker, preset));
            let mut card = col()
                .key(format!("team-panel-task:{}", task.id))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .padding(8.0)
                .radius(6.0)
                .fill(ink.text.alpha(0.04))
                .child(
                    theme::txt(&format!("{} - {}", task.id, task.title), T11M, ink.text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .help(&task.title),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .items_center()
                        .child(
                            theme::txt(assignee, T11, ink.muted)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(theme::txt(label, T11, color)),
                );
            if let Some(reason) = &task.block_reason {
                card = card.child(
                    theme::txt(reason, T11, ink.warning)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .help(reason),
                );
            }
            body = body.child(card);
        }
    }
    let workers: Vec<_> = detail
        .workers
        .iter()
        .filter(|worker| !worker.cleared)
        .collect();
    if !workers.is_empty() {
        body = body.child(theme::txt("Workers", T11M, ink.muted).pt(6.0));
        for worker in workers {
            let name = worker_name(s, worker, preset);
            let color = match worker.status {
                TeamWorkerStatus::WaitingForYou => ink.warning,
                TeamWorkerStatus::Running => ink.accent,
                _ => ink.muted,
            };
            body = body.child(
                col()
                    .key(format!("team-panel-worker:{}", worker.label))
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .padding(8.0)
                    .radius(6.0)
                    .fill(ink.text.alpha(0.04))
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .items_center()
                            .child(mark(ink, worker, name, 16.0))
                            .child(
                                theme::txt(&format!("{} - {name}", worker.label), T11M, ink.text)
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .items_center()
                            .child(
                                theme::txt(
                                    &format!("{} · {}", worker.task_id, status(worker.status)),
                                    T11,
                                    color,
                                )
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                            )
                            .children(super::context_label(
                                s,
                                ink,
                                worker.chat_id.as_deref(),
                                active(worker.status),
                                worker.context,
                            )),
                    ),
            );
        }
    }
    Some(
        col()
            .key("team-side-panel")
            .w(260.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .border(1.0, ink.border)
            .fill(ink.panel)
            .child(body.padding(12.0).scroll(ScrollSpec {
                stick_bottom: false,
            })),
    )
}

pub(super) fn gate(s: &State, ink: &Ink, gate: &TeamGate) -> El {
    let mut card = col()
        .key(format!("team-gate:{}", gate.id))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(8.0)
        .fill(ink.warning.alpha(0.08))
        .child(theme::txt(
            &format!("Gate {} - {}", gate.id, gate.task_id),
            T11M,
            ink.warning,
        ))
        .child(
            theme::txt(&gate.question, T12M, ink.text)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    if let Some(resolution) = &gate.resolution {
        card = card.child(
            theme::txt(&format!("Resolved: {resolution}"), T11, ink.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    } else {
        card = card.child(theme::txt("Waiting for a decision", T11, ink.warning));
        if !gate.options.is_empty() {
            card = card.child(
                theme::txt(
                    &format!("Options: {}", gate.options.join(", ")),
                    T11,
                    ink.muted,
                )
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
            );
            let mut actions = row().gap(6.0).flex_wrap();
            for option in &gate.options {
                let gate_id = gate.id.clone();
                let resolution = option.clone();
                actions = actions.child(
                    Button::new(option)
                        .variant(ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(s.bots.teams.thread.gate_pending.contains(&gate.id))
                        .on_press(move |s: &mut State| {
                            super::resolve_gate(s, &gate_id, &resolution);
                        })
                        .build(&s.editor.kit),
                );
            }
            card = card.child(actions);
        }
    }
    card
}

fn status(status: TeamWorkerStatus) -> &'static str {
    match status {
        TeamWorkerStatus::Running => "Running",
        TeamWorkerStatus::WaitingForLead => "Waiting for lead",
        TeamWorkerStatus::WaitingForYou => "Waiting for you",
        TeamWorkerStatus::Stopping => "Stopping",
        TeamWorkerStatus::Done => "Done",
        TeamWorkerStatus::Failed => "Failed",
        TeamWorkerStatus::Stopped => "Stopped",
        TeamWorkerStatus::Interrupted => "Interrupted",
        TeamWorkerStatus::Abandoned => "Abandoned",
    }
}

fn active(status: TeamWorkerStatus) -> bool {
    matches!(
        status,
        TeamWorkerStatus::Running
            | TeamWorkerStatus::WaitingForLead
            | TeamWorkerStatus::WaitingForYou
            | TeamWorkerStatus::Stopping
    )
}

pub(super) fn worker_name<'a>(
    s: &'a State,
    worker: &'a TeamWorker,
    preset: &'a TeamPreset,
) -> &'a str {
    if worker.ad_hoc {
        if let Some(agent) = s
            .editor
            .acp
            .agents
            .iter()
            .find(|agent| agent.id == worker.agent_id)
        {
            return &agent.label;
        }
        if !worker.agent_label.is_empty() {
            return &worker.agent_label;
        }
        return &worker.agent_id;
    }
    super::member_name(preset, &worker.bot_id).unwrap_or(&worker.label)
}

fn mark(ink: &Ink, worker: &TeamWorker, name: &str, size: f32) -> El {
    if worker.ad_hoc {
        let (icon, color) = theme::agent_glyph(Some(&worker.agent_id), ink);
        theme::ic(icon, size, color)
    } else {
        super::super::avatar(ink, Some(&worker.bot_id), name, size)
    }
}

fn latest<'a>(detail: &'a TeamThreadDetail, worker: &TeamWorker) -> Option<&'a TeamDispatch> {
    detail.dispatches.iter().rev().find(|dispatch| {
        dispatch.worker_id == worker.id && (dispatch.summary.is_some() || dispatch.facts.is_some())
    })
}

fn report_excerpt(text: &str) -> String {
    let mut excerpt: String = text
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(280)
        .collect();
    if excerpt.len() < text.len() {
        excerpt.push_str("...");
    }
    excerpt
}

pub(super) fn worker(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
    worker: &TeamWorker,
) -> El {
    let name = worker_name(s, worker, preset);
    let task = detail
        .tasks
        .iter()
        .find(|task| task.id == worker.task_id)
        .map_or(worker.task_id.as_str(), |task| task.title.as_str());
    let mut card = col()
        .key(format!("team-worker:{}", worker.label))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(12.0)
        .radius(8.0)
        .fill(ink.text.alpha(0.05))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(mark(ink, worker, name, 20.0))
                .child(
                    theme::txt(&format!("{} - {name}", worker.label), T12M, ink.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(super::context_label(
                    s,
                    ink,
                    worker.chat_id.as_deref(),
                    true,
                    worker.context,
                ))
                .child(theme::txt(status(worker.status), T11M, ink.muted)),
        )
        .child(
            theme::txt(&format!("{} - {task}", worker.task_id), T11, ink.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    if let Some(dispatch) = latest(detail, worker) {
        if let Some(summary) = &dispatch.summary {
            card = card.child(
                theme::txt(&report_excerpt(summary), T12, ink.text)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
        if let Some(facts) = dispatch
            .facts
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        {
            let text = if let Some(error) = facts.get("error").and_then(Value::as_str) {
                format!("Facts unavailable: {error}")
            } else {
                let head = facts.get("head").and_then(Value::as_str).unwrap_or("?");
                let clean = match facts.get("clean").and_then(Value::as_bool) {
                    Some(true) => "clean",
                    Some(false) => "dirty",
                    None => "unknown",
                };
                format!(
                    "{} @ {} - {clean}, {} changed file(s)",
                    facts
                        .get("branch")
                        .and_then(Value::as_str)
                        .unwrap_or(&worker.branch),
                    super::short_sha(head),
                    facts.get("changed").and_then(Value::as_u64).unwrap_or(0)
                )
            };
            card = card.child(
                theme::txt(&text, T11, ink.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
    }
    card.child(worker_actions(s, ink, detail, worker))
}

fn observed_head(detail: &TeamThreadDetail, worker: &TeamWorker) -> Option<String> {
    latest(detail, worker).and_then(|dispatch| {
        dispatch
            .facts
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|facts| facts.get("head").and_then(Value::as_str).map(str::to_owned))
    })
}

fn worker_actions(s: &State, ink: &Ink, detail: &TeamThreadDetail, worker: &TeamWorker) -> El {
    let kit = &s.editor.kit;
    let pending = s.bots.teams.thread.worker_actions.contains(&worker.id);
    let mut actions = row().gap(6.0).flex_wrap();
    let worker_id = worker.id.clone();
    actions = actions.child(
        Button::new("Review diff")
            .variant(ButtonVariant::Ghost)
            .control_size(rune_kit::ControlSize::Small)
            .disabled(pending)
            .on_press(move |s: &mut State| super::open_worker_diff(s, &worker_id))
            .build(kit),
    );
    if let Some(project) = detail
        .target
        .as_ref()
        .map(|target| target.project_id.clone())
    {
        let path = worker.path.clone();
        actions = actions.child(
            Button::new("Open code")
                .variant(ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    crate::editor::navigation::navigate(
                        s,
                        crate::editor::navigation::PendingNav::OpenProjectRunCheckout {
                            project_id: project.clone(),
                            checkout: path.clone().into(),
                        },
                        tx,
                    );
                })
                .build(kit),
        );
    }
    let settled = !active(worker.status);
    if settled
        && detail
            .target
            .as_ref()
            .is_some_and(|target| !target.checks.is_empty())
    {
        let worker_id = worker.id.clone();
        actions = actions.child(
            Button::new("Run checks")
                .variant(ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(pending)
                .on_press(move |s: &mut State| {
                    super::act_on_worker(s, &worker_id, TeamWorkerAction::Verify);
                })
                .build(kit),
        );
    }
    if active(worker.status) {
        let worker_id = worker.id.clone();
        actions = actions.child(
            Button::new("Stop")
                .variant(ButtonVariant::Outline)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(pending)
                .on_press(move |s: &mut State| {
                    super::act_on_worker(s, &worker_id, TeamWorkerAction::Stop);
                })
                .build(kit),
        );
    }
    if worker.status == TeamWorkerStatus::Interrupted {
        let worker_id = worker.id.clone();
        actions = actions.child(
            Button::new("Abandon")
                .variant(ButtonVariant::Outline)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(pending)
                .on_press(move |s: &mut State| {
                    super::act_on_worker(s, &worker_id, TeamWorkerAction::Abandon);
                })
                .build(kit),
        );
    }
    if settled && let Some(head) = observed_head(detail, worker) {
        if worker.accepted_sha.as_deref() != Some(head.as_str()) {
            let worker_id = worker.id.clone();
            actions = actions.child(
                Button::new("Accept")
                    .variant(ButtonVariant::Submit)
                    .control_size(rune_kit::ControlSize::Small)
                    .disabled(pending)
                    .help("Records approval of this exact commit. Does not merge or push.")
                    .on_press(move |s: &mut State| {
                        super::act_on_worker(
                            s,
                            &worker_id,
                            TeamWorkerAction::Accept { sha: head.clone() },
                        );
                    })
                    .build(kit),
            );
        } else {
            actions = actions.child(theme::txt("Accepted", T11, ink.success));
        }
    }
    actions
}

pub(super) fn context(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
) -> Option<El> {
    if detail.gates.is_empty() && detail.workers.is_empty() {
        return None;
    }
    let mut cards = col().w_full().min_w(0.0).gap(8.0);
    for team_gate in &detail.gates {
        cards = cards.child(gate(s, ink, team_gate));
    }
    for team_worker in &detail.workers {
        cards = cards.child(worker(s, ink, preset, detail, team_worker));
    }
    Some(
        col()
            .key("team-context")
            .w_full()
            .min_w(0.0)
            .min_h(0.0)
            .max_h(220.0)
            .px(20.0)
            .pt(6.0)
            .gap(4.0)
            .child(theme::txt("Team activity", T11M, ink.muted))
            .child(cards.max_h(190.0).min_h(0.0).scroll(ScrollSpec {
                stick_bottom: false,
            })),
    )
}

/// One line above the composer: who is replying, which worker is on which
/// task, and who is queued for a turn. Built from the thread's live detail.
pub(super) fn activity(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
) -> Option<El> {
    let mut parts: Vec<(String, rune::Color)> = Vec::new();
    let mut replying: Vec<&str> = Vec::new();
    for post in detail.posts.iter().filter(|post| {
        post.status == protocol::team::TeamPostStatus::Running
            && post.kind != protocol::team::TeamPostKind::Owner
            && post.worker_id.is_none()
    }) {
        if !replying.contains(&post.name.as_str()) {
            replying.push(&post.name);
        }
    }
    if !replying.is_empty() {
        let verb = if replying.len() == 1 { "is" } else { "are" };
        parts.push((
            format!("{} {verb} replying", replying.join(", ")),
            ink.accent,
        ));
    }
    for worker in detail.workers.iter().filter(|worker| active(worker.status)) {
        let name = worker_name(s, worker, preset);
        let task = detail
            .tasks
            .iter()
            .find(|task| task.id == worker.task_id)
            .map_or(String::new(), |task| format!(": {}", task.title));
        let mut text = format!("{name} on {}{task}", worker.task_id);
        let color = match worker.status {
            TeamWorkerStatus::Running => ink.text,
            TeamWorkerStatus::WaitingForYou => ink.warning,
            _ => ink.muted,
        };
        if worker.status != TeamWorkerStatus::Running {
            text.push_str(&format!(" ({})", status(worker.status).to_lowercase()));
        }
        parts.push((text, color));
    }
    if !detail.waiting.is_empty() {
        parts.push((format!("Waiting: {}", detail.waiting.join(", ")), ink.muted));
    }
    if parts.is_empty() {
        return None;
    }
    let mut line = row()
        .key("team-activity")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .items_center()
        .flex_wrap()
        .py(2.0);
    for (text, color) in parts {
        line = line.child(
            theme::txt(&text, T11, color)
                .min_w(0.0)
                .max_w(320.0)
                .truncate()
                .help(&text),
        );
    }
    Some(line)
}

pub(super) fn tray(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
) -> Option<El> {
    let active_workers: Vec<_> = detail
        .workers
        .iter()
        .filter(|worker| active(worker.status))
        .collect();
    let clearable = detail
        .workers
        .iter()
        .any(|worker| !worker.cleared && settled(worker.status));
    if active_workers.is_empty() && !clearable {
        return None;
    }
    let waiting = active_workers
        .iter()
        .filter(|worker| {
            worker.chat_id.as_deref().is_some_and(|chat_id| {
                s.bots
                    .teams
                    .thread
                    .worker_permissions
                    .get(chat_id)
                    .is_some_and(|cards| !cards.is_empty())
            })
        })
        .count()
        + detail
            .gates
            .iter()
            .filter(|gate| gate.resolution.is_none())
            .count();
    let mut list = col().w_full().min_w(0.0).gap(4.0);
    for worker in &active_workers {
        let name = worker_name(s, worker, preset);
        let worker_id = worker.id.clone();
        let pending = s.bots.teams.thread.worker_actions.contains(&worker.id);
        list = list.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(mark(ink, worker, name, 18.0))
                .child(
                    theme::txt(&format!("{} - {name}", worker.label), T11M, ink.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(theme::txt(status(worker.status), T11, ink.muted))
                .child(
                    Button::new("Stop")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(pending)
                        .on_press(move |s: &mut State| {
                            super::act_on_worker(s, &worker_id, TeamWorkerAction::Stop);
                        })
                        .build(&s.editor.kit),
                ),
        );
    }
    let mut head = row().w_full().items_center().gap(8.0).child(theme::txt(
        &format!(
            "{} {}",
            active_workers.len(),
            if active_workers.len() == 1 {
                "worker"
            } else {
                "workers"
            }
        ),
        T11M,
        ink.text,
    ));
    if waiting > 0 {
        head = head.child(theme::txt(
            &format!("{waiting} waiting on you"),
            T11M,
            ink.warning,
        ));
    }
    if clearable {
        head = head.child(
            Button::new("Clear failed")
                .variant(ButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(s.bots.teams.thread.clearing > 0)
                .on_press(super::clear_failed)
                .build(&s.editor.kit),
        );
    }
    Some(
        col()
            .key("team-worker-tray")
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .pb(8.0)
            .child(head)
            .child(list),
    )
}

fn settled(status: TeamWorkerStatus) -> bool {
    matches!(
        status,
        TeamWorkerStatus::Failed
            | TeamWorkerStatus::Stopped
            | TeamWorkerStatus::Interrupted
            | TeamWorkerStatus::Abandoned
    )
}
