# Bot team chat tasks

## Design

[Bot team chat](design.md)

## Global Constraints

- A team is the existing preset extended with members, team instructions and member roles; its PM role is the lead. Lead, Dev and QA are three different members. No product limit on member count.
- An owner post without a mention wakes only the lead; `@Name` wakes that member; `@all` wakes every member. One owner post allows at most 12 member turns. One member turn runs per thread at a time.
- Team chat turns run in the bot's home with its saved permission mode and no bot capability, bound to no repository. Only an explicit Start creates a team run, worktree or check process.
- Runs are started only from a team thread; the existing PM -> Dev -> QA run rules, exact-SHA acceptance and restart rules are unchanged. One active run per thread.
- Restart never replays a member turn without a saved final post.
- `gokod` 0.5.0 implements this contract; the app shows Teams only with 0.5.0 or newer.

## Impact map

Entry: `crates/daemon/src/server.rs::Client::dispatch` (team preset and team run requests); Rune `apps/rune/src/bots/list.rs::panel` (Teams button) and `apps/rune/src/bots/team_runs.rs::view`. Planned entry: `bot.team_thread.*` requests and the Teams sidebar section ([design](design.md#interfaces)), pending approval.
Flow: Rune -> owner IPC -> `BotService` -> `TeamPresets` / `TeamRuns` -> `ChatManager` turns with `TurnOrigin::Team` -> ACP. Planned flow: Rune team chat -> `bot.team_thread.post` -> Team Chat routing -> `ChatManager` team chat turn -> member post -> mention routing; Start card -> `bot.team_run.start` with `thread_id`, pending approval.
State changes: `bot.db` preset records (`bot_team_presets`), team runs and attempts; planned: team threads, posts, member sessions, remembered start settings, preset members/instructions (pending approval).
External effects: ACP sessions per member and thread; existing team worktrees and check processes only after Start; `bot.team_thread.changed` and `bot.team_run.changed` events.
Change candidates: `crates/protocol/src/team.rs`, `crates/protocol/src/message.rs`, `crates/bots/src/schema.rs`, `crates/bots/src/team_presets.rs`, new `crates/bots/src/team_chat.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/team_runs.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `apps/rune/src/bots/{list,state,team_runs,team_presets}.rs`, new `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/view_tests.rs`, fake ACP fixture, new `crates/daemon/tests/bot_team_chat_ipc.rs`, Bots wiki.
Verification: `cargo test -p bots`, `cargo test -p daemon --test bot_team_chat_ipc --test bot_team_runs_ipc --test bot_team_presets_ipc`, `cargo test -p goko-rune bots`, workspace gates, wiki validator, real Goko Dev smoke.
Verified at: 18c605f8d3210f70b9c1c64c2dd5d474f99fa721

## Tasks

### Task 1 — Extend presets into teams

Files: `crates/protocol/src/team.rs::TeamPreset`, `::TeamPresetAction`, `crates/bots/src/team_presets.rs`, `crates/bots/src/service.rs::BotService::delete`, `crates/daemon/tests/bot_team_presets_ipc.rs`.
Interfaces: produces `TeamPreset.members` (bot ID, name snapshot, role) and `instructions` for Tasks 2–5; existing records decode with members = PM, Dev, QA and empty instructions.
Change: Save validates members (at least one, no duplicates, existing bots), lead/Dev/QA are distinct members (Dev and QA may be missing for chat-only teams but a run requires both), instructions ≤ 2 KiB, member role ≤ 200 bytes. Deleting a bot removes it from members and marks a held role missing. Export stays v1 and reports that extra members and instructions are omitted.
Verify: `cargo test -p daemon --test bot_team_presets_ipc` adds: an old preset record loads as a three-member team; a five-member save round-trips; duplicate or role-overlapping members are refused; deleting a member marks its role missing; export of a five-member team contains only PM/Dev/QA and reports the omission.
Progress: done
Result: `cargo test -p daemon --test bot_team_presets_ipc --test bot_team_runs_ipc` — 7 and 6 passed: legacy preset lists three role members, five-member round-trip, refused member/role/instruction cases, chat-only team refuses export and run with "assign a lead, Dev and QA", deleted member dropped and deleted Dev marked missing, export reports omitted team fields.

### Task 2 — Team threads and member turns

Files: `crates/bots/src/schema.rs::MIGRATIONS`, new `crates/bots/src/team_chat.rs`, `crates/bots/src/chat.rs::TurnOrigin`, `::ChatManager`, `crates/bots/src/service.rs`, `crates/protocol/src/team.rs`, `crates/protocol/src/message.rs::Request`, `::Event`, `crates/daemon/src/server.rs::Client::dispatch`, `crates/daemon/Cargo.toml` (0.5.0), `crates/app-core/tests/fixtures/fake_acp_agent.py`, new `crates/daemon/tests/bot_team_chat_ipc.rs`.
Interfaces: consumes Task 1 teams; produces owner-only `bot.team_thread.list/open/post/stop` and `bot.team_thread.changed` for Task 4, and thread IDs for Task 3.
Change: Store threads, posts, member sessions (last seen sequence) and turn queue. Route an owner post to the lead, `@Name` or `@all`, ignoring mentions in code, block quotes and quoted strings; member replies wake mentioned members within the 12-turn budget and then add a system post. Run one member turn per thread at a time through `ChatManager` with a team chat origin: bot home, saved permission mode, no capability, prompt with team, members, roles, instructions and bounded quoted history (40 posts, 32 KiB). Stop cancels and clears. Skip paused or deleted members with a system post. On restart, mark a running turn interrupted and drop waiting turns with system posts. Message UUID idempotency; posts capped at 64 KiB.
Verify: `cargo test -p daemon --test bot_team_chat_ipc` covers: a plain post wakes only the lead; `@Dev` and `@all`; a mention chain stops after 12 turns with a system post; unknown and code-quoted names wake nobody; Stop clears waiting turns; restart during a turn leaves an interrupted post and the fixture log shows one prompt; same UUID returns the saved post and changed text is refused; no team chat turn gets the bot capability environment. `cargo test -p bots` covers the migration and mention parser cases.
Progress: done
Result: `cargo test -p daemon --test bot_team_chat_ipc` — 10 passed: lead-only default, `@Dev` and `@all`, 12-turn cap with system post, unknown and code-quoted mentions, Stop clears waiting turns, restart leaves an interrupted post with one prompt, message UUID idempotency, no capability, owner-only, missing lead. `cargo test -p bots` — 118 passed. Waiting turns are dropped on restart without a system post (design updated).

### Task 3 — Start runs from a thread

Files: `crates/protocol/src/team.rs::BotTeamRunInput`, `crates/bots/src/team_runs.rs`, `crates/bots/src/team_chat.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`.
Interfaces: consumes Task 2 threads; produces runs linked by `thread_id`, linked runs in `bot.team_thread.open`, remembered start settings per team and project, and the parsed `goko-task` brief on lead posts for Task 4.
Change: `bot.team_run.start` accepts an optional `thread_id` for a team selection, refuses a thread with an active run, and records the thread. Save the project, base and checks per team and project after a successful start, and propose `cargo test` or `npm test` from the checkout when none is saved. Parse one final fenced `goko-task` JSON block on lead posts into a brief; anything else stays text. Old ad hoc runs remain readable.
Verify: `cargo test -p daemon --test bot_team_chat_ipc` adds: Start from a thread links the run and a second Start in that thread is refused while active; the PM question can be answered and the run reaches Ready for review with the fixture; remembered settings return on the next open; a malformed `goko-task` block yields no brief. `cargo test -p daemon --test bot_team_runs_ipc` stays green.
Progress: done
Result: `cargo test -p daemon --test bot_team_chat_ipc` — 16 passed: thread start links the run and refuses a second active start, PM answer posted to the thread and the run reaches Ready for review, wrong-team thread refused, start settings suggest `cargo test` and remember the last start, lead `goko-task` brief parsed and malformed or non-lead blocks ignored. `bot_team_runs_ipc` 6, `bot_team_presets_ipc` 7, `bots_ipc` 24 passed.

### Task 4 — Team chat in Rune

Files: `apps/rune/src/bots/list.rs::panel`, new `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_presets.rs` (team form), `apps/rune/src/bots/team_runs.rs` (run cards and reused detail), `apps/rune/src/bots/state.rs`, `apps/rune/src/bots.rs::workspace`, `apps/rune/src/daemon.rs::supports_teams`, `apps/rune/src/view_tests.rs`.
Interfaces: consumes Tasks 1–3 requests and events.
Change: Teams section above the bot list with each team and **+ New team**; team form with members (pick or Create bot), lead/Dev/QA, instructions and member roles; team view with thread list, posts with avatars, composer with unresolved-mention hint, Stop, Start task and Start card (brief, project, branch, test command line with first-use confirmation), live run card, PM question answered from the composer, review card with Review diff, Open code and Approve. Replace the Runs/Presets screens and the ad hoc form; keep import/export inside the team form and the New team menu; list team runs and Older runs. Gate on `gokod` 0.5.0.
Verify: `cargo test -p goko-rune bots` adds: Teams and New team render in the sidebar with a 0.5.0 daemon and not with 0.4.1; selecting a team sends `bot.team_thread.open`; a draft with an unknown `@Name` shows the hint; Start is disabled without Dev, QA or a confirmed command; a pending PM question routes the composer to `bot.team_run.act` answer; review card Approve sends accept with the candidate SHA.
Progress: done
Result: `cargo test -p goko-rune` — 1150 passed, covering the Teams sidebar and 0.5.0 gate, team form validation and Create bot round-trip, thread list and posts, audience line and mention chips, send with UUID reuse, PM answer from the composer, Start sheet prefill/trust/parsed checks, task brief card, review card Approve, Stop. Headless `goko-rune --snap` against a 0.5.0 daemon checked the sidebar, team form, chat and Start sheet visually; spacing, labels, pluralization and sheet centering were fixed after review. The sidebar team status dot is omitted (no cheap per-team data); Start task needs an existing thread.

### Task 5 — Verify end to end and document

Files: `docs/llm/domains/goko-bots.md`, `docs/llm/INDEX.md`, `AGENTS.md` (gokod version line).
Interfaces: consumes Tasks 1–4.
Change: Merge the delta, update the Bots overview and Sources, and record the daemon version.
Verify: `cargo fmt --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, wiki validator. In isolated Goko Dev with Devin ACP and `deepseek-v4-flash-high`: create a four-bot team, post without a mention (lead only replies), `@QA` once, Start the checkout fix from the thread, answer PM in the composer, and approve the verified commit; the root checkout stays unchanged.
Progress: done
Result: `cargo fmt --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace` (2058 passed, 15 ignored, 0 failing) and the wiki validator (102 requirements, 0 errors) pass; the delta is merged into the Bots wiki. Real Devin ACP with `deepseek-v4-flash-high` in an isolated daemon: a lead-only reply, `@QA` wakes only QA, the task started from the thread, PM asked about shipping and the answer was posted to the thread, Dev waited for permission and the request showed in the task card, then checks and QA passed on one commit and the run reached Ready for review with the base checkout clean and one file changed. The real run found and fixed three defects: members mentioning each other to acknowledge, permission cards lost after reopening a thread, and a QA verdict returned as a bare final JSON object. Approve was not pressed.

## Files inspected, no change

- `crates/bots/src/team_checks.rs` — check execution is reused unchanged after Start.
- `crates/app-core/src/worktrees.rs` — team worktree creation is reused unchanged.
- `apps/rune/src/bots/chat.rs` — transcript and permission card rendering to reuse for posts.

## Approval Gate

Status: approved

## Decision Log

- 2026-11-25: Owner chose: an unaddressed post goes to the lead; code work starts only from a Start card; Dev and QA are assigned in the team. Owner asked for no member limit.
- 2026-11-25: Owner approved the design, tasks and delta together and asked that DeepSeek V4.1 Flash Max (Devin CLI) write the code, with the orchestrator reviewing and verifying the final result.
