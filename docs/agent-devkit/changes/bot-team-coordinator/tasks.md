# Bot team coordinator tasks

## Design

[Bot team coordinator](design.md)

## Global Constraints

- The lead runs workers only when the team's Lead can run workers setting is on (default off, never exported or imported) and the thread has an owner-saved target (one registered local Git project, one base branch, one to five test commands saved with the trust confirmation). Only the lead's turn gets the thread-scoped capability; no other member, Home chat or worker gets it.
- A worker is a team member other than the lead, with saved permission mode Read only, Ask or Accept edits, not busy in a team run, project run or other worker, running in its own Goko-created worktree and branch from the base SHA pinned at start. At most four workers are active per thread. Worktree paths never come from a client or agent.
- Goko never pushes, merges or deletes a worktree. Only the owner answers worker permission prompts. `verify` runs only the owner-saved commands, as argument lists without a shell, on the exact clean commit of a worker in a detached checkout. Accept needs an unchanged HEAD and a clean worktree.
- One owner post opens a work window of 12 turns shared by member turns, lead wakes, worker starts, follow-ups and verifications; after a restart a worker's window is a fresh budget of 6. A worker's limit is 30 minutes of active time excluding time waiting for the owner.
- Restart never replays a worker turn, a queued follow-up or a verification and does not wake the lead. An interrupted worker takes no follow-up. A stop that cannot be confirmed within 30 seconds leaves the worker Interrupted, never Failed, and the lead never retries it automatically.
- A follow-up to a running worker is queued one at a time and delivered when the turn ends; `read` returns at most 8 KiB of recent output.
- Existing `bot.team_run.*` requests, runs and Task history stay readable and unchanged; the app gets no new entry to start a run.
- `gokod` 0.6.0 implements this contract; the app shows Teams only with 0.6.0 or newer.

## Impact map

Entry: `crates/daemon/src/server.rs::Client::dispatch` (team thread and run requests, `bot_request_allowed` for capability callers); `crates/bots/src/team_chat.rs::TeamChat` (lead and member turns); `crates/cli/src/args.rs::parse` (`gokoc`); Rune `apps/rune/src/bots/team_chat.rs` and `team_chat_start.rs` (thread chat and Start sheet).
Flow: Rune or `gokoc` -> daemon `Client::dispatch` -> `BotService` -> `TeamChat`/`TeamRuns` -> `ChatManager::start_team` with `TurnOrigin::Team` -> ACP agent in the bot home or a team worktree; capability tokens come from `CapabilityRegistry::issue` in `chat.rs` for Home chats only today.
State changes: `bot.db` team threads, posts, start settings, runs; planned: team workers, worker turns, worker check results, thread targets, post `worker_id` (pending approval).
External effects: ACP sessions, team worktrees and branches, check processes, daemon events; planned: lead capability env in the lead's agent process and worker worktrees created from lead commands (pending approval).
Change candidates: `crates/protocol/src/{team,message}.rs`, `crates/bots/src/{schema,team_chat,team_presets,chat,capability,service,team_checks}.rs`, new `crates/bots/src/team_workers.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `crates/cli/src/{args,commands}.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, new `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/{team_chat,team_chat_start,team_form,team_runs,state,chat}.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/view_tests.rs`, the Bots wiki.
Verification: `cargo test -p bots`, `cargo test -p daemon --test bot_team_workers_ipc --test bot_team_chat_ipc --test bot_team_runs_ipc --test bot_team_presets_ipc --test bots_ipc`, `cargo test -p goko-cli`, `cargo test -p goko-rune`, workspace gates, wiki validator, real Goko Dev smoke with Devin ACP and DeepSeek V4 Flash.
Verified at: 3d581f22f7bf63f0f05acd3aa3ddfd8218fd71ee

## Tasks

### Task 1 — Team setting, thread target and 0.6.0

Files: `crates/protocol/src/team.rs::TeamPreset`, `::TeamPresetAction`, `::TeamThread`, `::TeamThreadDetail`, `crates/protocol/src/message.rs::Request`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/team_presets.rs`, `crates/bots/src/team_chat.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `crates/daemon/tests/bot_team_presets_ipc.rs`.
Interfaces: produces `lead_runs_workers` on teams and `TeamThread.target` for Tasks 2–5; owner-only `bot.team_thread.set_target`; `gokod` 0.6.0.
Change: Add `lead_runs_workers` (default false) to the preset record and `Save`; it requires a lead and at least one other member; export omits it and import creates false. `set_target` stores project, base branch and checks on the thread after resolving the registered project and branch, validating the check list with the existing limits, and requiring the trust flag; it also updates the remembered per team and project settings. `TeamThreadDetail` returns the target. Bump the daemon to 0.6.0.
Verify: `cargo test -p daemon --test bot_team_presets_ipc --test bot_team_chat_ipc` covers: save with the setting needs a second member; old records load with it off; export omits it and import turns it off; `set_target` stores and returns the target, remembers it per team and project, refuses an unregistered project, unknown branch, empty, six or invalid checks, a missing trust flag and a thread of another team.
Progress: todo
Result: none

### Task 2 — Worker lifecycle in the bots crate

Files: new `crates/bots/src/team_workers.rs`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/chat.rs::TeamWorker`, `::start_team`, `::run_turn`, `crates/bots/src/team_chat.rs`, `crates/bots/src/service.rs`, `crates/bots/src/lib.rs`, `crates/protocol/src/team.rs`, `crates/protocol/src/message.rs::Event`, `crates/app-core/tests/fixtures/fake_acp_agent.py`.
Interfaces: consumes Task 1 targets; produces `BotService` methods to start, follow up, list, show, read and stop workers by thread, `TeamWorker`, `TeamPost.worker_id` and `TeamThreadDetail.workers`, and lead wakes with budgets, for Tasks 3–5.
Change: Migration for workers, worker turns and check results. Start validates member, target, mode, busy claims, four-worker cap, brief and window budget, resolves the base to a SHA, creates the worktree and branch without hooks, records the worker and starts a turn through `ChatManager` with the member's saved settings and no capability. A worker turn prompt follows the design. On settle, inspect the worktree (branch, full HEAD, clean, changed file count), store the report, post a worker post, and queue one coalesced lead wake within the window. Follow-up starts another turn in the same worktree with the brief, previous report and message for a settled worker, queues one message for a running worker and delivers it when the turn ends, and is refused for an interrupted worker. `read` returns the last 8 KiB of the worker's recent output. Stop cancels the turn and kills its process group; the worker is Stopping and stays claimed until the end is observed, then Stopped; after 30 seconds without confirmation it becomes Interrupted with the note "Could not confirm the process stopped". Workers count against bot deletion. The team turn timeout for workers is 30 minutes of active time, excluding permission waits. Recovery on open marks running workers and verifications interrupted without waking the lead.
Verify: `cargo test -p bots` covers the worker state machine, window budgets (12, fresh 6 after restart), coalesced wakes, busy and refusal rules, report excerpting, the permission-wait time limit, the queued follow-up (one at a time, delivered after the turn, dropped on restart), refusal for an interrupted worker, bounded `read`, and Stop ending Stopped when observed and Interrupted when unconfirmed; `cargo test -p daemon --test bot_team_chat_ipc` stays green.
Progress: todo
Result: none

### Task 3 — Lead capability, `gokoc team`, and the lead prompt

Files: `crates/bots/src/capability.rs::BotCaller`, `::CapabilityRegistry`, `crates/bots/src/chat.rs`, `crates/bots/src/team_chat.rs::build_prompt`, `crates/bots/src/service.rs`, `crates/protocol/src/message.rs::Request`, `crates/daemon/src/server.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, new `crates/daemon/tests/bot_team_workers_ipc.rs`, `crates/daemon/tests/bots_ipc.rs`.
Interfaces: consumes Task 2 service methods; produces lead-only requests `bot.team_worker.start`, `follow_up`, `list`, `show`, `read`, `stop`, and the `gokoc team worker` commands (verify is wired in Task 4).
Change: Add a capability scope (Home or Team lead with thread ID). Issue a lead capability and `GOKO_CLI` for the lead's team chat turn only when the team has the setting on and the thread has a target; keep every other team turn and worker without one. The daemon allows a team-lead capability only `bot.cli.status` and the lead worker requests, resolving the thread from the capability and refusing everything else. `gokoc` gains `team worker start|follow-up|list|show|read|stop`, generating a request ID per invocation and printing it. The lead prompt lists the commands, the target and the startable members, and states the rules; without the mode or target it says workers are unavailable.
Verify: `cargo test -p daemon --test bot_team_workers_ipc --test bots_ipc` and `cargo test -p goko-cli` cover: the fake lead starts a worker through `gokoc`, the worker commits and the report posts with the observed commit; two workers finishing together wake the lead once; follow-up reuses the worktree; every start refusal; no capability without the mode or target; a lead capability is refused for `bot.request.send`, items and another thread; a non-lead member and workers get no capability; request ID retries return the first receipt; the base checkout stays untouched.
Progress: todo
Result: none

### Task 4 — Verify, owner actions and worker permissions

Files: `crates/bots/src/team_workers.rs`, `crates/bots/src/team_checks.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/protocol/src/{team,message}.rs`, `crates/daemon/src/server.rs`, `crates/cli/src/{args,commands}.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`.
Interfaces: consumes Tasks 2–3; produces `verify` for the lead and the owner, owner-only `bot.team_worker.open` and `bot.team_worker.act` (`stop`, `verify`, `accept`, `clear`), and the `for_worker` option on `bot.permission.answer`, for Task 5.
Change: `verify` requires a clean worktree and a commit beyond base, creates a detached checkout of that exact commit, runs the thread target's saved commands with the existing runner, stores per-command evidence keyed to the commit, posts a summary and wakes the lead within the window; a restart or Stop interrupts it. `open` returns a worker's turn transcript pages, the pinned base-to-HEAD diff and check evidence. `act` implements Stop, Run checks, Accept (clean, unchanged HEAD, records acceptance only) and Clear (hides settled failed, stopped and interrupted workers from the tray and header, keeping cards and transcripts). `for_worker` on a permission answer remembers the tool kind and command text for that worker in memory and auto-allows an identical later request until Stop or restart.
Verify: `cargo test -p daemon --test bot_team_workers_ipc` covers: verify runs only saved commands on the exact commit and records evidence, refuses dirty or uncommitted work, interrupts on Stop, moved commit leaves old evidence as history; Accept records only the unchanged clean commit and refuses a moved or dirty one; Clear hides only settled failed, stopped and interrupted workers; the owner can open transcript, diff and evidence; a permission request is owner-only, `for_worker` auto-allows the identical repeat and not a different command; a lead cannot answer permissions.
Progress: todo
Result: none

### Task 5 — Team chat UI for the coordinator

Files: `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_chat_start.rs` (becomes the target sheet), `apps/rune/src/bots/team_form.rs`, `apps/rune/src/bots/team_runs.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/daemon.rs::supports_teams`, `apps/rune/src/view_tests.rs`.
Interfaces: consumes Tasks 1–4 requests and events.
Change: Gate Teams on 0.6.0. Team settings gets the Lead can run workers toggle. The thread header shows the target chip and the warning chip, and a Target sheet (project, branch, test command lines, trust checkbox, suggestions) replaces the Start sheet and Start task button. Remove the Code task card and `goko-task` stripping. Worker cards per the design with status, brief, report, observed commit, evidence and the actions Review diff, Open code, Run checks, Stop and Accept; transcript opens in place. Add the worker tray above the composer ("N workers", one row per active worker with avatar, name, status and Stop, a badge "N waiting on you", and Clear failed). Pin worker permission cards above the composer with Allow, Deny and Allow for this worker. Reload on `bot.team_thread.changed`. Keep Task history for old runs.
Verify: `cargo test -p goko-rune` covers: Teams gated on 0.6.0; the toggle sends the save; the target sheet needs the trust checkbox and sends `set_target`; the chip and warning chip; no Start task button or Code task card; worker card states and each action sends the expected request; the tray shows the count, the waiting badge, Stop and Clear failed and sends the matching requests; pinned cards and Allow for this worker; thread reload on the event. Headless `goko-rune --snap` review of the thread with workers, target sheet and pinned cards against a 0.6.0 daemon.
Progress: todo
Result: none

### Task 6 — Verify end to end and document

Files: `docs/llm/domains/goko-bots.md`, `docs/llm/INDEX.md`, `AGENTS.md`.
Interfaces: consumes Tasks 1–5.
Change: Merge the delta, update the Bots overview and Sources, and record the daemon version and the new test command.
Verify: `cargo fmt --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, wiki validator. Real smoke in an isolated Goko Dev home with Devin ACP and `deepseek-v4-flash-high`: bind the checkout project, ask the lead to fix the coupon, answer permission prompts from the pinned cards, read the report and commit, ask for a change and see a follow-up, run checks on the exact commit, review the diff and Accept; the base checkout stays unchanged.
Progress: todo
Result: none

## Files inspected, no change

- `crates/bots/src/team_runs.rs` — the pipeline and its API stay; its evidence and acceptance rules inform `verify` and Accept.
- `crates/app-core/src/worktrees.rs` — worktree and detached checkout creation without hooks is reused.
- `crates/bots/src/request.rs` — the existing bot-to-bot request path stays unchanged.

## Approval Gate

Status: pending

## Decision Log

- 2026-11-25: After a newer pull of the coordination reference (675 commits), owner asked to follow it more exactly. Added: follow-up in any state with one queued message for a running worker, stop that settles only when observed and otherwise leaves the worker Interrupted, `read`, and a worker tray. Deliberately not copied: task graphs, decision gates, group addresses, worker capability, lead approval of permissions. Joint approval is pending again.
- 2026-11-25: Owner asked to work like the coordinator-and-workers model of the coordination reference. Owner chose: the fixed pipeline becomes a tool of the lead (exact-commit verification kept as `verify`); the lead starts workers itself while the owner answers every permission prompt; the owner binds one project to each thread.
