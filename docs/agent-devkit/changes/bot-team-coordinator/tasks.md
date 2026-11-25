# Bot team coordinator tasks

## Design

[Bot team coordinator](design.md)

## Global Constraints

- The lead runs workers only when the team's Lead can run workers setting is on (default off, never exported or imported) and the thread has an owner-saved target (one registered local Git project, one base branch, one to five test commands saved with the trust confirmation). Lead can answer worker permission prompts is a second switch, off by default, needing the first. Only the lead's turn gets the thread-scoped lead capability; a worker gets only a dispatch-scoped capability allowing `done` and `ask`; no other member and no Home chat gets either.
- A worker is a team member other than the lead, with saved permission mode Read only, Ask or Accept edits, not busy in a team run, project run or other worker, running in its own Goko-created worktree and branch from the base SHA pinned at start, or from the HEAD of a settled, clean worker with at least one commit when started with `--from`. At most four workers are active per thread. Worktree paths never come from a client or agent.
- Tasks: at most 50 per thread, dependencies only on tasks of the same thread without cycles; `ready` needs every dependency `completed`, no open gate and no active dispatch; only a worker's `done` completes a task and three failed dispatches fail it.
- `done` is accepted once from the active dispatch; a turn that ends without `done` and without a pending `ask` fails the dispatch ("ended without reporting"). Observed commit facts never change the reported outcome.
- Goko never pushes, merges or deletes a worktree. The owner answers worker permission prompts; the lead may answer only when the second switch is on, and the first answer wins. `verify` runs only the owner-saved commands, as argument lists without a shell, on the exact clean commit of a worker in a detached checkout. Accept needs an unchanged HEAD and a clean worktree.
- One owner post opens a work window of 12 turns shared by member turns, lead wakes, worker starts, follow-ups, replies and verifications; after a restart a worker's window is a fresh budget of 6. A worker's limit is 30 minutes of active time excluding time waiting for a permission answer, the lead or a gate.
- Restart never replays a worker turn, a queued message or a verification and does not wake the lead. An interrupted worker takes no follow-up. A stop that cannot be confirmed within 30 seconds leaves the worker Interrupted, never Failed, and the lead never retries it automatically; `abandon` releases its claim and refuses later reports.
- A follow-up to a running worker is queued one at a time and delivered when the turn ends; group sends reach only live workers; `read` returns at most 8 KiB.
- Existing `bot.team_run.*` requests, runs and Task history stay readable and unchanged; the app gets no new entry to start a run.
- `gokod` 0.6.0 implements this contract; the app shows Teams only with 0.6.0 or newer.

## Impact map

Entry: `crates/daemon/src/server.rs::Client::dispatch` (team thread and run requests, `bot_request_allowed` for capability callers); `crates/bots/src/team_chat.rs::TeamChat` (lead and member turns); `crates/cli/src/args.rs::parse` (`gokoc`); Rune `apps/rune/src/bots/team_chat.rs` and `team_chat_start.rs` (thread chat and Start sheet).
Flow: Rune or `gokoc` -> daemon `Client::dispatch` -> `BotService` -> `TeamChat`/`TeamRuns` -> `ChatManager::start_team` with `TurnOrigin::Team` -> ACP agent in the bot home or a team worktree; capability tokens come from `CapabilityRegistry::issue` in `chat.rs` for Home chats only today.
State changes: `bot.db` team threads, posts, start settings, runs; planned: tasks, dependencies, workers, dispatches, worker turns, gates, check results, thread targets, post `worker_id` (pending approval).
External effects: ACP sessions, team worktrees and branches, check processes, daemon events; planned: lead and worker capability env in agent processes and worktrees created from lead commands (pending approval).
Change candidates: `crates/protocol/src/{team,message}.rs`, `crates/bots/src/{schema,team_chat,team_presets,chat,capability,service,team_checks}.rs`, new `crates/bots/src/team_tasks.rs` and `team_workers.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `crates/cli/src/{args,commands}.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, new `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/{team_chat,team_chat_start,team_form,team_runs,state,chat}.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/view_tests.rs`, the Bots wiki.
Verification: `cargo test -p bots`, `cargo test -p daemon --test bot_team_workers_ipc --test bot_team_chat_ipc --test bot_team_runs_ipc --test bot_team_presets_ipc --test bots_ipc`, `cargo test -p goko-cli`, `cargo test -p goko-rune`, workspace gates, wiki validator, real Goko Dev smoke with Devin ACP and DeepSeek V4 Flash.
Verified at: 3d581f22f7bf63f0f05acd3aa3ddfd8218fd71ee

## Tasks

### Task 1 - Team settings, thread target and 0.6.0

Files: `crates/protocol/src/team.rs::TeamPreset`, `::TeamPresetAction`, `::TeamThread`, `::TeamThreadDetail`, `crates/protocol/src/message.rs::Request`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/team_presets.rs`, `crates/bots/src/team_chat.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `crates/daemon/tests/bot_team_presets_ipc.rs`.
Interfaces: produces `lead_runs_workers`, `lead_answers_prompts` and `TeamThread.target` for Tasks 2-6; owner-only `bot.team_thread.set_target`; `gokod` 0.6.0.
Change: Add the two switches (default false) to the preset record and `Save`; the first needs a lead and another member and the second needs the first; export omits both and import creates false. `set_target` stores project, base branch and checks on the thread after resolving the registered project and branch, validating the check list with the existing limits and requiring the trust flag; it also updates the remembered per team and project settings. `TeamThreadDetail` returns the target. Bump the daemon to 0.6.0.
Verify: `cargo test -p daemon --test bot_team_presets_ipc --test bot_team_chat_ipc` covers: save with the switches needs a second member and the second switch needs the first; old records load with both off; export omits them and import turns them off; `set_target` stores and returns the target, remembers it per team and project, refuses an unregistered project, unknown branch, empty, six or invalid checks, a missing trust flag and a thread of another team.
Progress: todo
Result: none

### Task 2 - Task graph and gates

Files: new `crates/bots/src/team_tasks.rs`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/service.rs`, `crates/bots/src/lib.rs`, `crates/protocol/src/team.rs`, `crates/protocol/src/message.rs::Event`.
Interfaces: consumes Task 1; produces `BotService` methods to create, list, show and update tasks, create and resolve gates, and a `TeamThreadDetail` with `tasks` and `gates`, for Tasks 3-6.
Change: Migration for tasks, dependencies and gates. Create validates title and spec limits, the 50-task cap, same-thread dependencies and cycles. Status is derived from dependencies, gates, blocks and dispatches (`pending`, `ready`, `dispatched`, `completed`, `failed`, `blocked`); the lead may only block or clear a block. A gate blocks its task until resolved by the first resolution; emit thread changed events.
Verify: `cargo test -p bots` covers: the second task becomes ready only after the first completes; cycles, foreign and unknown dependencies and the cap are refused; a block and a clear; a gate blocks and the first resolution wins; statuses survive reopening the store.
Progress: todo
Result: none

### Task 3 - Worker lifecycle in the bots crate

Files: new `crates/bots/src/team_workers.rs`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/chat.rs::TeamWorker`, `::start_team`, `::run_turn`, `crates/bots/src/team_chat.rs`, `crates/bots/src/team_tasks.rs`, `crates/bots/src/service.rs`, `crates/bots/src/lib.rs`, `crates/protocol/src/team.rs`, `crates/protocol/src/message.rs::Event`, `crates/app-core/tests/fixtures/fake_acp_agent.py`.
Interfaces: consumes Tasks 1-2; produces `BotService` methods to start, follow up, send, reply, list, show, read, stop and abandon workers by thread, `done` and `ask` for the active dispatch, `TeamPost.worker_id`, `TeamThreadDetail.workers`, and lead wakes with budgets, for Tasks 4-6.
Change: Migration for workers, dispatches and worker turns. Start takes a ready task or creates one from a spec, validates member, target, mode, busy claims, four-worker cap, spec and window budget, resolves the base to a SHA, creates the worktree and branch without hooks, records the worker and first dispatch and starts a turn through `ChatManager` with the member's saved settings; `--retry-of` starts a fresh worker, and `--from` starts the worktree at the HEAD of a settled, clean worker with a commit beyond its start and takes the diff from there. `done` settles the dispatch once (success completes the task, failure fails it); a turn ending without `done` or `ask` fails the dispatch and returns the task to ready, failing it after three. `ask` posts the question and leaves the dispatch Waiting for lead; `reply` queues the answer as the next turn. On settle inspect the worktree (branch, full HEAD, clean, changed file count), store the report, post a worker post and queue one coalesced lead wake within the window. Follow-up creates a follow-up task and dispatch for a settled worker, queues one message for a running worker, and is refused for an interrupted one; group sends reach live workers only. `read` returns the last 8 KiB. Stop cancels the turn and kills its process group; the worker is Stopping and stays claimed until the end is observed, then Stopped; after 30 seconds it becomes Interrupted with the note "Could not confirm the process stopped". `abandon` releases the claim and refuses later reports. Workers count against bot deletion. The worker time limit is 30 minutes of active time excluding waits. Recovery on open marks running workers and verifications interrupted without waking the lead.
Verify: `cargo test -p bots` covers the worker and dispatch state machine, retries and the three-attempt failure, `done` once and ignored repeats, a missing `done`, `ask` and `reply`, window budgets (12, fresh 6 after restart), coalesced wakes, busy and refusal rules, `--from` (builds on the earlier commit, refused for a running, dirty or commitless source), report excerpting, the wait-excluded time limit, the queued follow-up (one at a time, delivered after the turn, dropped on restart), refusal for an interrupted worker, group sends to live workers only, bounded `read`, Stop ending Stopped when observed and Interrupted when unconfirmed, and `abandon`; `cargo test -p daemon --test bot_team_chat_ipc` stays green.
Progress: todo
Result: none

### Task 4 - Lead and worker capabilities, `gokoc team`, and prompts

Files: `crates/bots/src/capability.rs::BotCaller`, `::CapabilityRegistry`, `crates/bots/src/chat.rs`, `crates/bots/src/team_chat.rs::build_prompt`, `crates/bots/src/service.rs`, `crates/protocol/src/message.rs::Request`, `crates/daemon/src/server.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, new `crates/daemon/tests/bot_team_workers_ipc.rs`, `crates/daemon/tests/bots_ipc.rs`.
Interfaces: consumes Tasks 2-3; produces lead-only requests `bot.team_task.create|list|show|update`, `bot.team_worker.start|follow_up|send|list|show|read|stop|abandon|reply`, `bot.team_gate.create|resolve`, worker-only `bot.team_dispatch.done|ask`, and the matching `gokoc team` commands (verify, approve and deny are wired in Task 5).
Change: Add a capability scope (Home, Team lead with thread ID, Worker with thread, worker and dispatch). Issue a lead capability and `GOKO_CLI` for the lead's team chat turn only when the team has the first switch on and the thread has a target, and a worker capability for a worker turn; keep every other turn without one. The daemon allows each scope only its own requests, resolving the thread and dispatch from the capability and refusing everything else. `gokoc` gains the `team task`, `team worker`, `team gate`, `team done` and `team ask` commands, generating a request ID per invocation and printing it. The lead prompt lists the commands, target, tasks, workers, open gates and startable members and states the rules; the worker prompt carries the task and the worker contract; without the mode or target the lead prompt says workers are unavailable.
Verify: `cargo test -p daemon --test bot_team_workers_ipc --test bots_ipc` and `cargo test -p goko-cli` cover: the fake lead creates dependent tasks and starts a worker through `gokoc`, the worker commits and calls `done`, and the report posts with the observed commit; `failed`, a missing `done`, `ask` and `reply`; two workers settling together wake the lead once; follow-up and group send; every start refusal; no capability without the mode or target; a lead capability refused for `bot.request.send`, items and another thread; a worker capability refused for anything but `done` and `ask` of its own dispatch; non-lead members get none; request ID retries return the first receipt; the base checkout stays untouched.
Progress: todo
Result: none

### Task 5 - Verify, owner actions, gates and permissions

Files: `crates/bots/src/team_workers.rs`, `crates/bots/src/team_checks.rs`, `crates/bots/src/team_tasks.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/protocol/src/{team,message}.rs`, `crates/daemon/src/server.rs`, `crates/cli/src/{args,commands}.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`.
Interfaces: consumes Tasks 2-4; produces `verify` and `approve`/`deny` for the lead, owner-only `bot.team_worker.open`, `bot.team_worker.act` (`stop`, `verify`, `accept`, `abandon`, `clear`), `bot.team_gate.resolve`, and the `for_worker` option on `bot.permission.answer`, for Task 6.
Change: `verify` requires a clean worktree and a commit beyond base, creates a detached checkout of that exact commit, runs the thread target's saved commands with the existing runner, stores evidence keyed to the commit, posts a summary and wakes the lead within the window; a restart or Stop interrupts it. `open` returns a worker's turn transcript pages, the pinned base-to-HEAD diff and evidence. `act` implements Stop, Run checks, Accept (clean, unchanged HEAD, records acceptance only), Abandon (interrupted workers) and Clear (hides settled failed, stopped, interrupted and abandoned workers from the tray and header). `for_worker` remembers the tool kind and command text for that worker in memory and auto-allows an identical later request until Stop or restart. Lead `approve` and `deny` need the second switch, post the answer and reason, and queue a deny reason as a message for the worker's next turn; the first answer wins against the owner.
Verify: `cargo test -p daemon --test bot_team_workers_ipc` covers: verify runs only saved commands on the exact commit and records evidence, refuses dirty or uncommitted work, interrupts on Stop, and a moved commit leaves old evidence as history; Accept records only the unchanged clean commit and refuses a moved or dirty one; Abandon only for interrupted workers; Clear hides only settled failed, stopped, interrupted and abandoned workers; the owner can open transcript, diff and evidence; `for_worker` auto-allows the identical repeat and not a different command; lead approve and deny are refused when the second switch is off and recorded with the first-answer-wins rule when on; the owner resolves a gate and wakes the lead.
Progress: todo
Result: none

### Task 6 - Team chat UI for the coordinator

Files: `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_chat_start.rs` (becomes the target sheet), `apps/rune/src/bots/team_form.rs`, `apps/rune/src/bots/team_runs.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/daemon.rs::supports_teams`, `apps/rune/src/view_tests.rs`.
Interfaces: consumes Tasks 1-5 requests and events.
Change: Gate Teams on 0.6.0. Team settings gets the two switches, the second with its warning. The thread header shows the target chip, the warning chip and a compact task list with status and dependencies; a Target sheet (project, branch, test command lines, trust checkbox, suggestions) replaces the Start sheet and Start task button. Remove the Code task card and `goko-task` stripping. Worker cards with status, task, report, observed commit, evidence and the actions Review diff, Open code, Run checks, Stop, Abandon and Accept; gate cards with option buttons; the transcript opens in place. Add the worker tray above the composer ("N workers", one row per active worker with avatar, name, status and Stop, a badge "N waiting on you", and Clear failed). Pin worker permission cards above the composer with Allow, Deny and Allow for this worker. Reload on `bot.team_thread.changed`. Keep Task history for old runs.
Verify: `cargo test -p goko-rune` covers: Teams gated on 0.6.0; both switches send the save; the target sheet needs the trust checkbox and sends `set_target`; the chip and warning chip; the task list; no Start task button or Code task card; worker card states and each action sends the expected request; gate buttons resolve; the tray shows the count, the waiting badge, Stop and Clear failed; pinned cards and Allow for this worker; thread reload on the event. Headless `goko-rune --snap` review of the thread with tasks, workers, gates, target sheet and pinned cards against a 0.6.0 daemon.
Progress: todo
Result: none

### Task 7 - Verify end to end and document

Files: `docs/llm/domains/goko-bots.md`, `docs/llm/INDEX.md`, `AGENTS.md`.
Interfaces: consumes Tasks 1-6.
Change: Merge the delta, update the Bots overview and Sources, and record the daemon version and the new test command.
Verify: `cargo fmt --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, wiki validator. Real smoke in an isolated Goko Dev home with Devin ACP and `deepseek-v4-flash-high`: bind the checkout project, ask the lead to fix the coupon as two dependent tasks, answer permission prompts from the pinned cards, see a worker question answered through `reply`, read the report and commit, ask for a change and see a follow-up, run checks on the exact commit, review the diff and Accept; the base checkout stays unchanged.
Progress: todo
Result: none

## Files inspected, no change

- `crates/bots/src/team_runs.rs` - the pipeline and its API stay; its evidence and acceptance rules inform `verify` and Accept.
- `crates/app-core/src/worktrees.rs` - worktree and detached checkout creation without hooks is reused.
- `crates/bots/src/request.rs` - the existing bot-to-bot request path stays unchanged.

## Approval Gate

Status: approved

## Decision Log

- 2026-11-25: Owner approved the design, tasks and delta together ("ok làm đi") after the mobile-approval question. Implementation starts at Task 1 with DeepSeek V4.1 Flash Max (Devin CLI) writing code and the orchestrator reviewing and verifying each task. Phone approval of worker prompts is not part of this change; a refreshed Mobile Bots plan follows it.
- 2026-11-25: Owner asked why the deliberately skipped parts were left out and to follow the coordination reference fully. Added: tasks with dependencies, gates, a worker capability with `done` and `ask`, `reply`, group sends to live workers, `abandon`, `--retry-of`, and an opt-in switch for the lead to answer worker permission prompts. Still not copied, for technical reasons: `@idle` and `@worktree` addresses (a Goko worker has no idle live session and owns its worktree), keep-open and release (sessions end each turn), reset, other machines, nested coordinators. Joint approval is pending again.
- 2026-11-25: After a newer pull of the coordination reference (675 commits), owner asked to follow it more exactly. Added: follow-up in any state with one queued message for a running worker, stop that settles only when observed and otherwise leaves the worker Interrupted, `read`, and a worker tray. Deliberately not copied: task graphs, decision gates, group addresses, worker capability, lead approval of permissions. Joint approval is pending again.
- 2026-11-25: Owner asked to work like the coordinator-and-workers model of the coordination reference. Owner chose: the fixed pipeline becomes a tool of the lead (exact-commit verification kept as `verify`); the lead starts workers itself while the owner answers every permission prompt; the owner binds one project to each thread.
