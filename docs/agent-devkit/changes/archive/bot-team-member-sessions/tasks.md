# Bot team member sessions tasks

## Design

[Bot team member sessions](design.md)

## Global Constraints

- Only member chat turns (`TeamDirectory::Thread`) resume a saved session, send
  unseen posts and use the given tracking. The PM, Dev and QA stages of a code run
  and project workers keep one fresh session per turn and ignore any saved session.
- A team turn still gets no bot capability, the 12-turn budget, Stop, restart
  recovery (running posts become interrupted, never replayed), the member's saved
  permission mode, model and effort every turn, the thread-pinned project skills,
  the 15-minute turn limit and the 90-second agent setup limit.
- The full history window keeps its 40-post limit and drops its byte cap from
  32 KiB to 24,000 bytes. Unseen posts use the same 24,000-byte cap, newest kept,
  with a marker when older posts were omitted.
- A resumed turn sends the team context again only when its fingerprint changed,
  after a daemon restart (tracking is in memory only), or after 8 resumed turns.
  The tracking advances only after a turn that completed.
- Before resuming, a chat whose last reported usage is at least 75% of its size
  starts a new session with the full window. A setup timeout while resuming clears
  the saved session id.
- No protocol, IPC request or daemon version change. This change adds
  `BOT-team-sessions` and does not edit `BOT-team-chat`.
- Repository files describe the reference as "coordination reference" and never
  name it.

## Impact map

Entry: `crates/bots/src/team_chat.rs::TeamChat::post` wakes members; `run_thread` calls `run_member_turn`, which today creates a worker chat per turn and calls `ChatManager::start_team`.
Flow: `run_member_turn` -> `create_worker_chat` (new `bot_chats` row, kind `worker`) -> `build_prompt` + `history` (40 posts, 32 KiB) -> `ChatManager::start_team` -> `execute_turn` (`stored = None` for team workers, so `session/load` is never used; skill index from `project_skills::thread_context` appended to every prompt) -> `acp_driver::start` (already loads `stored_session` when `supports_load_session`, returns `fresh = loaded.is_none()`) -> `set_chat_session` stores the session id after start for every turn -> `finish_turn` shuts the connection down and removes the slot for team turns. Stage turns use `TeamDirectory::Isolated` (PM) and `Checkout` (Dev, QA) from `team_runs.rs` and must stay fresh.
State changes: new `bot_team_member_chats(thread_id, bot_id, chat_id, created_at)` appended to `MIGRATIONS`, created lazily in one transaction. Member chats now persist across turns (`bot_chats` rows and `acp_session_id`); `bot_chat_usage` is read for the 75% ceiling. In-memory given tracking per chat in `ChatManager`, lost on restart. No post, thread or protocol field changes; old per-turn chats stay readable from their posts.
External effects: the agent process still starts and exits every turn, now with `session/load` of the saved id on resumed turns, which an agent may replay or reject; a failed load falls back to a new session. Provider-side session files per (thread, member). Prompt size per turn changes; real token and cost effects are unmeasured until the Debug page comparison.
Change candidates: `crates/bots/src/{schema,store,team_chat,chat}.rs`, `apps/rune/src/bots/team_chat/debug.rs`, `apps/rune/src/view_tests.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `docs/llm/domains/goko-bots.md`, `docs/llm/INDEX.md` only if the wiki index text needs it, `AGENTS.md` verification line.
Verification: baseline before source edits (`cargo test -p bots -p protocol`, `cargo test -p daemon --test bot_team_chat_ipc --test bot_skill_projects_ipc --test bots_ipc`, `cargo test -p goko-rune bots`) must pass first. Observed 2026-11-26 on this working tree: bots 134, protocol 26, daemon IPC 58 and rune bots 80 passed; `cargo test --workspace` passed 2,088 with 0 failed and 15 ignored. `cargo clippy --workspace --all-targets -- -D warnings` failed on two committed test-code lints (`crates/bots/src/team_checks.rs:347`, `crates/bots/src/team_runs.rs:223`) that are fixed outside this change; re-run it after they are fixed and do not count them against this change. The working tree holds uncommitted `bot-project-skills` and `bot-thread-debug` code in the same files; it is user-owned, so build on it and never revert or reformat it.
Verified at: `2dd91172bcaedea113429884d8043fede7c74fe2` plus the uncommitted working tree described above.

## Tasks

### Task 1 — Record the before measurement

Files: none edited; evidence recorded in this task's `Result`.
Interfaces: produces the comparison figures Task 6 reuses.
Change: Before any source edit, in an isolated Goko Dev home with a real Devin ACP agent and DeepSeek, run one scripted six-post thread on a three-member team (for example: question to the lead, a `@Dev` request, a `@QA` request, two follow-ups, a wrap-up) and record, for each member chat, the context and cost the daemon reports. Read them from `TeamPost.usage` in the `bot.team_thread.open` reply, which is what the Debug page shows. Save the script text and the figures in `Result`. State plainly if the agent reports no cost. Skip this task only if the owner says so, and then say that no baseline exists.
Verify: the `Result` lists the daemon version, agent, model, the script and a table of per-chat context and cost, or says exactly what was not reported.
Progress: done
Result: Measured on 2026-11-26 with `gokod 0.8.0` (current `target/debug/gokod`) on a copy of an isolated dev home (`/tmp/goko.aOvgciyj/home`), agent `devin` (`devin acp --process-model in-process`), model `deepseek-v4-flash-high`, team `checkout bug fixes` (PM/DEV/QA). Script, six owner posts: (1) "Lead: in one sentence, what should we check for a coupon total bug?" (2) "@Checkout DEV: in one sentence, where would you look?" (3) "@Checkout QA: in one sentence, what test would you run?" (4) "Follow-up: keep the answer to one sentence." (5) "Follow-up: no code changes yet; just confirm the plan." (6) "Wrap-up: summarize the plan in one sentence." All member posts ended `done`; `TeamPost.usage` from `bot.team_thread.open`, one chat per turn, size 1,048,576 each: PM 22,782; DEV 27,006; QA 23,112; PM 23,131; PM 23,317; PM 23,678. Cost was **not reported** (`usage.cost` absent for every chat), so there is no cost figure and no savings claim.

### Task 2 — Persist one chat per member and resume it

Files: `crates/app-core/tests/fixtures/fake_acp_agent.py`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/store.rs::BotStore`, `crates/bots/src/team_chat.rs::run_member_turn`, `crates/bots/src/team_chat.rs::create_worker_chat`, `crates/bots/src/chat.rs::execute_turn`, `crates/bots/src/chat.rs::ChatManager`, `crates/daemon/tests/bot_team_chat_ipc.rs`.
Interfaces: produces a member chat id per (thread, bot) and a saved session id that resumed turns load; Tasks 3 and 4 consume both.
Change: Append `bot_team_member_chats` (primary key thread and bot, unique chat, all three cascading) and add a get-or-create that makes the row and the `worker` chat in one transaction. `run_member_turn` uses it instead of creating a chat per turn. In `execute_turn`, `TeamDirectory::Thread` turns read `chat_session` as the stored id; stage and project turns keep `None`. Before reading it, if `chat_usage` for the chat is at least 75% of its size, clear the saved id so a new session starts. If agent setup times out while a saved id exists, clear it. Give `ChatManager` a test-only setup limit with the 90-second default, in the style of `with_timings`. Extend the fake agent so the `team_chat` case can advertise `loadSession` (flag `FAKE_ACP_LOAD`), reject `session/load` (flag `FAKE_ACP_LOAD_FAIL`) and hang in `session/load` (flag `FAKE_ACP_LOAD_HANG`), keeping every existing case unchanged.
Verify: `cargo test -p bots` covers get-or-create is idempotent, keyed by thread and bot, and cascades when the bot is deleted; a chat at 80% usage drops its saved id and one at 70% or with no usage keeps it. `cargo test -p daemon --test bot_team_chat_ipc` covers: a member's two turns share one chat id and the fake agent log shows `session_new` then `session_load` of the first session id; the same bot in two threads uses two chats; a failing or unsupported load logs a new session and the turn still replies; a hung load with a short test limit errors the turn and the next turn logs `session_new`; a Dev or QA stage of a code run still logs `session_new` and never `session_load`; the existing 19 tests still pass.
Progress: done
Result: Baseline before source edits (2026-11-26): `cargo test -p bots -p protocol` → bots 134 passed, protocol 26 passed; `cargo test -p daemon --test bot_team_chat_ipc --test bot_skill_projects_ipc --test bots_ipc` → 5 + 19 + 24 = 48 passed (the brief said 58; this working tree reports 48); `cargo test -p goko-rune bots` → 80 passed. After Task 2: `cargo test -p bots` → 136 passed; `cargo test -p daemon --test bot_team_chat_ipc` → 25 passed (19 existing + 6 new). New tests cover get-or-create idempotency, thread/bot keying and bot-delete cascade; the 80% / 70% / no-usage ceiling; a shared chat id plus `session_load` of the first session id; the same bot in two threads; a failed and an unsupported load; a hung load with the test-only `GOKO_TEAM_SETUP_TIMEOUT_MS=200` hook read by `ChatManager::new`; and a Dev/QA stage that never loads. The fake agent's `team_chat` load returns config options so the existing options probe does not add a second `session_new`.

### Task 3 — Build the unseen-post prompt parts

Files: `crates/bots/src/team_chat.rs::history`, `crates/bots/src/team_chat.rs::build_prompt`, `crates/bots/src/team_chat.rs::run_member_turn`, `crates/bots/src/chat.rs::TeamWorker`, `crates/bots/src/chat.rs::ChatManager::start_team`.
Interfaces: consumes Task 2's member chat id; produces a team turn that carries three parts (team context, full window, optional unseen posts) for Task 4.
Change: Split today's prompt into the team context (team, role, lead, roster, team instructions, reply rules, the lead's task-block rule) and the posts. Lower the window byte cap to 24,000. Add the unseen posts: posts of the thread after the member's last `done` post whose `chat_id` is this member chat, excluding the member's own posts and any running post, newest kept within 24,000 bytes with an "earlier posts omitted" marker. With no such `done` post, there are no unseen posts and the full window is used. Keep every post quoted data. `start_team` carries the parts; `execute_turn` still sends the full prompt (team context + window + skill index) until Task 4.
Verify: unit tests in `crates/bots/src/team_chat.rs` with named cases: three posts after the member's reply give exactly those three in order; the member's own earlier reply and an interrupted post are excluded; no `done` post in this chat gives no unseen posts; a post from a pre-change per-turn chat does not count as seen; 30,000 bytes of new posts keep the newest under 24,000 with the marker; the full window respects 40 posts and 24,000 bytes. `cargo test -p daemon --test bot_team_chat_ipc` still passes with behavior unchanged for the first turn of each member.
Progress: done
Result: `cargo test -p bots` → 142 passed, including the six named tests: `three_posts_after_the_members_reply_are_the_unseen_posts`, `the_members_own_reply_and_a_running_post_are_not_unseen`, `no_done_post_in_this_chat_has_no_unseen_posts`, `a_pre_change_per_turn_chat_does_not_count_as_seen`, `thirty_thousand_bytes_of_new_posts_keep_the_newest_under_the_cap`, and `the_full_window_keeps_forty_posts_and_the_byte_cap`. `cargo test -p daemon --test bot_team_chat_ipc` → 25 passed, so the first turn of each member is unchanged. `WINDOW_CAP` is 24,000 bytes; `build_prompt` returns `TeamPrompt { context, window, unseen }`; `start_team` takes `impl Into<TeamPrompt>`, so the `team_runs.rs` stage call still compiles unchanged.

### Task 4 — Send only what changed

Files: `crates/bots/src/chat.rs::execute_turn`, `crates/bots/src/chat.rs::finish_turn`, `crates/bots/src/chat.rs::ChatManager`, `crates/bots/src/team_chat.rs::build_prompt`, `crates/daemon/tests/bot_team_chat_ipc.rs`.
Interfaces: consumes Task 3's three parts and Task 2's `fresh` flag from `acp_driver::start`; produces the final prompt choice.
Change: Keep an in-memory entry per chat of the fingerprint of the team context plus skill index last sent in a completed turn, and the count of resumed turns since. In `execute_turn`, a new session sends team context, full window and skill index. A resumed session with the same fingerprint and fewer than 8 resumed turns sends only the unseen posts (or the full window when there are none) without the team context or index. A resumed session with a different or missing fingerprint, or on its 8th resumed turn, sends the team context and index worded as replacing the earlier ones, plus the unseen posts. `finish_turn` updates the entry only when the turn status is done; a stopped, failed or interrupted turn leaves it as it was.
Verify: `cargo test -p daemon --test bot_team_chat_ipc` covers, reading the fake agent's prompt log: a member's second prompt contains the new posts, not its own reply, the older posts or the team context, and is shorter than its first; editing the team instructions makes the next prompt carry the new text once and the one after omit it; toggling the thread's project skills resends the index once; a daemon restart makes the next resumed prompt carry the context once; the 8th resumed turn carries it again; a Stop in the middle of a turn leaves the next turn carrying the posts that turn would have seen; a load that fails sends the full window with the team context; prompts for two members and for two threads never contain each other's posts; the 12-turn budget, Stop, restart, mention routing and no-capability tests still pass. `cargo test -p bots` covers the fingerprint changing with member name, role, roster and instructions.
Progress: done
Result: `cargo test -p bots` → 144 passed, including `the_context_fingerprint_tracks_the_context_and_skill_index` and `the_team_context_fingerprint_changes_with_member_role_roster_and_instructions`. `cargo test -p daemon --test bot_team_chat_ipc` → 32 passed (19 existing + 6 from Task 2 + 7 new), including `a_resumed_turn_sends_only_new_posts`, `editing_the_team_instructions_resends_the_context_once`, `toggling_thread_project_skills_resends_the_index_once`, `a_daemon_restart_sends_the_context_once`, `the_eighth_resumed_turn_sends_the_context_again`, `a_stopped_turn_does_not_advance_the_tracking`, `two_members_and_two_threads_do_not_share_prompts`, and the failed-load full-window assertions. The given tracking lives in a `ChatManager` map keyed by chat (the team `ChatSlot` is removed after each turn), so it survives slot removal but not a daemon restart; a new session always sends the full window and index, a resumed turn with the same fingerprint sends only unseen posts, and a resumed turn with a changed/unknown fingerprint or the 8th resumed turn resends the context and index with the replacement wording.

### Task 5 — Relabel the Debug count

Files: `apps/rune/src/bots/team_chat/debug.rs::usage_block`, `apps/rune/src/view_tests.rs`.
Interfaces: independent of Tasks 2-4; reads `TeamPost.chat_id` and `usage` as today.
Change: Rename the Debug usage label "TURNS" to "CHATS". The existing per-chat de-duplication stays, so a member chat shared by several posts counts once.
Verify: `cargo test -p goko-rune bots` with a new case: three posts of two chats show "CHATS 2" and one cost total, and no existing Debug test changes except for the label.
Progress: done
Result: `cargo test -p goko-rune bots` → 81 passed (80 baseline + 1 new). `bots_thread_debug_counts_chats_once_and_sums_their_cost` renders three posts across two chats as `CHATS` `2` with one `$0.05` total; the existing `bots_thread_debug_shows_ids_usage_and_copies_them` still passes with the label change.

### Task 6 — Measure after, document and verify

Files: `docs/llm/domains/goko-bots.md`, `docs/agent-devkit/changes/bot-team-member-sessions/delta.md`, `AGENTS.md`.
Interfaces: consumes Tasks 1-5.
Change: Repeat Task 1's script and record the same figures after the change; report only what the daemon reports, say so if cost is absent and make no savings claim without a number. Update the wiki through `document-wiki`'s `## Task updates`: the page intro still says a member turn uses "a fresh session", so describe the persistent member chat and the unseen-post turns, and merge `BOT-team-sessions` from the delta. Add `cargo test -p daemon --test bot_team_chat_ipc` as the check that covers member sessions in the `AGENTS.md` verification list only if it is not already described there.
Verify: `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings` (record separately any failure that is not in this change's files); `cargo build --workspace`; `cargo test --workspace`; the wiki validator from the installed `document-wiki` skill; `rg -i` for the reference app's name over the repository finds nothing outside `target` and `.git`. Real-agent figures before and after are in `Result`; if Task 1 was skipped, say there is no baseline.
Progress: done
Result: After measurement (same copied dev home, `gokod 0.8.0` with this change, schema 13, same team/agent/model and six-post script): six member turns now use three chats — PM chat `93f25ff1` used 24,406 (shared by 4 PM posts), DEV `b8253def` used 27,128, QA `f5487694` used 23,206; size 1,048,576 each. Before: six chats, used 22,782 / 27,006 / 23,112 / 23,131 / 23,317 / 23,678. `usage.cost` is absent before and after, so there is no cost figure and no savings claim; the Debug page reports the agent's latest context per chat, not per-turn prompt size, while the daemon prompt-log tests show the resumed prompt is shorter. Wiki: `docs/llm/domains/goko-bots.md` intro updated and `BOT-team-sessions` merged; `delta.md` marked `Merged into docs/llm: 2026-11-26`; validator 11 files/105 requirements, 0 errors/warnings. `AGENTS.md` unchanged because `cargo test -p daemon --test bot_team_chat_ipc` is already described at line 20. Checks: `cargo fmt --all -- --check` passed; `cargo clippy --workspace --all-targets -- -D warnings` failed only on the two pre-existing lints (`crates/bots/src/team_checks.rs:347`, `crates/bots/src/team_runs.rs:223`); `cargo build --workspace` passed; `cargo test --workspace` passed 2,116 with 0 failed and 15 ignored; wiki validator passed. The reference-name check over the repository's own files (excluding `target`, `.git`, and the third-party `vendor/ghostty` submodule) is empty after replacing the repository-owned mentions with the role label. Including vendor, the only word-boundary hit is a GNOME accessibility package inside vendor/ghostty; the remaining vendor matches are substring false positives in vendored code, not reference-app names.

## Files inspected, no change

- `crates/bots/src/acp_driver.rs` — `start` already loads a stored session and reports `fresh`.
- `crates/app-core/src/acp.rs` — `load_bot_session` is the existing `session/load` call.
- `crates/bots/src/team_runs.rs` — stage turns choose `Isolated` and `Checkout`; they stay fresh.
- `crates/bots/src/project_skills.rs` — `thread_context` supplies the index whose fingerprint is tracked.
- `crates/protocol/src/team.rs` and `crates/protocol/src/message.rs` — no wire change.
- `apps/rune/src/bots/team_chat.rs` — post transcripts already load by `chat_id`; they now show the member session.

## Approval Gate

Status: approved

## Decision Log

2026-11-26: Owner approved design, tasks and delta by handing the implementation prompt to a second agent.
2026-11-26: Owner asked to finish all tasks; repository-owned reference-app mentions were replaced with the role label, and the third-party `vendor/ghostty` submodule was left untouched.
