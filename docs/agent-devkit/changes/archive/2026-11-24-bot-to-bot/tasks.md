# Bot-to-bot requests tasks

## Design

[Bot-to-bot requests: status, question, and handoff](design.md)

## Global Constraints

- Bot state is daemon-owned; `apps/rune` never opens `bot.db`.
- A request is sent only by a bot capability during a running turn; the daemon token is never given to an agent.
- Requests stay on one daemon on one computer; no network, pairing, or remote bots.
- `bot.db` migration 3 only adds `bot_requests` and its indexes; no existing table is rebuilt.
- Request text is capped at 64 KiB; a hidden request or answer block is capped at 16 KiB and marks a truncation.
- A request depth above 3, a target queue of 16 requests, a self-send, an unknown name, a paused target, and a sender turn that is not running are refused.
- Any bot on the daemon may address any other; there is no allowlist and no owner approval.
- A request cannot change the target's purpose, model, effort, permission mode, or paused flag.
- The owner sees every request, status, answer, and error line in both chats.
- `gokod` stays 0.3.0; the app gate and the bundled `gokoc`/`gokod` pairing do not change.
- Phase 1 and change 1 behavior is unchanged except the chat queue becoming a FIFO that holds one owner message and up to 16 bot requests.
- The automated checks use the fake ACP agent; real agents remain a manual smoke test.

## Impact map

Entry: `crates/daemon/src/server.rs::Connection::dispatch` (new `Request::BotRequestSend` and `Request::BotCliList` arms), `crates/bots/src/service.rs::BotService::request_send`, `crates/bots/src/chat.rs::ChatManager::send_request`, `crates/cli/src/commands.rs::run`, and `apps/rune/src/bots/chat.rs::message_view`.

Flow: bot turn → `gokoc bot send` → `Request::BotRequestSend` → daemon `Connection::dispatch` (Caller::Bot) → `BotService::request_send` → `ChatManager::send_request` → `bot_requests` row plus target chat queue or turn → ACP turn → `ChatManager::finish_turn` → `deliver_answer` → sender chat message plus answer turn → `Event::BotChatMessage` → `apps/rune/src/bots/state.rs::apply_event` → Chat.

State changes: `GOKO_HOME/bot.db` gains `bot_requests` (migration 3); `bot_messages` gains bodies with a `bot_request` marker; in memory `ChatSlot.queued` becomes a `VecDeque<QueuedTurn>` and `RunningTurn`/`TurnJob` carry a `TurnOrigin`. No existing table or setting changes.

External effects: ACP child process turns in the target and sender bots; file writes under bot homes by the agents' own tools (unchanged); no network calls.

Change candidates: `crates/bots/src/request.rs` (new); `crates/bots/src/{schema.rs,store.rs,service.rs,chat.rs,preamble.rs,lib.rs}`; `crates/protocol/src/{bot.rs,message.rs}`; `crates/daemon/src/{server.rs,main.rs}`; `crates/daemon/tests/bots_ipc.rs`; `crates/cli/src/{args.rs,commands.rs}`; `crates/cli/tests/bots_cli.rs`; `crates/app-core/tests/fixtures/fake_acp_agent.py`; `apps/rune/src/bots/chat.rs`; `apps/rune/src/view_tests.rs`; `AGENTS.md`; `README.md`; `docs/llm/domains/goko-bots.md`; `docs/agent-devkit/INDEX.md`.

Verification: `cargo test -p protocol`; `cargo test -p bots`; `cargo test -p goko-cli`; `cargo test -p daemon --test bots_ipc`; `cargo test -p goko-rune bots`; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; the `agent-desktop` app check in the design.

Verified at: 8b7f048d0d5f595fc56f0c8ab853e0c3c5a4bb3f (HEAD; the working tree also holds the open `bot-agent-launch` change, whose protocol, launch, chat, and app edits are read as current source).

## Tasks

### Task 1 — Store: migration 3 and request records

Files: `crates/bots/src/schema.rs::MIGRATIONS`; `crates/bots/src/store.rs::{BotRequestRecord, NewBotRequest, BotRequestStatus, BotStore::create_request, BotStore::request, BotStore::queued_requests, BotStore::mark_request_running, BotStore::mark_request_delivered, BotStore::mark_request_answered, BotStore::mark_request_failed, BotStore::mark_running_requests_failed, BotStore::requests_to, BotStore::requests_from}`

Interfaces: Produces the `bot_requests` store API used by the service and chat runtime; consumes nothing.

Change: Add migration 3 with the table and indexes from the design, including the `delivered` status and the self-referential root. Map rows to `BotRequestRecord` with the purpose, status, depth, root, answer, error, and timestamps. `create_request` inserts a row; `queued_requests(to_chat_id)` returns the queued rows oldest first; `mark_request_running`, `mark_request_delivered`, `mark_request_answered`, and `mark_request_failed` update the status and the answer, error, and `answered_at` fields; `mark_running_requests_failed` returns the rows it changed; `requests_to` and `requests_from` list a bot's rows. A bot or chat delete cascades its requests through the foreign keys. A malformed database keeps the existing open error.

Verify: `cargo test -p bots store` — a fresh database is at migration 3 and reopening it changes nothing; a request round-trips with every field; queued rows come back in creation order; each status transition is visible; `mark_running_requests_failed` returns only the running rows; deleting a sender, a target, or a chat removes the matching rows; a Phase 1 database migrates without losing its bots or messages.

Progress: done

Result: `cargo test -p bots store` — 21 passed, 0 failed (new: request round-trip, queue order, status transitions with a not-found id, running requests failed together, cascade on bot delete, migration 3 over a version-2 database; reopen expects `user_version` 3); `cargo clippy -p bots --all-targets -- -D warnings` and `cargo fmt --all -- --check` clean. Written by DeepSeek V4.1 Flash after Task 2 (its enums are reused), reviewed by the orchestrator.

### Task 2 — Protocol: purpose, status, receipt, roster, and requests

Files: `crates/protocol/src/bot.rs::{BotRequestPurpose, BotRequestStatus, BotRequestReceipt, BotCliBot, BotCliRoster}`; `crates/protocol/src/message.rs::{Request::BotRequestSend, Request::BotCliList, tests}`

Interfaces: Produces the wire types and the two capability-only requests; consumes nothing.

Change: Add the enums with the serde names `status`, `question`, `handoff`, `queued`, `running`, `delivered`, `answered`, and `failed`, the receipt `{ request_id, to, purpose, status }`, and the roster `{ bots: [{ name, agent_label, paused, turn, needs_you }] }`. Add `bot.request.send { to, purpose, text }` and `bot.cli.list` to `Request`. Round-trip every new type and both requests; keep the existing request and event tests passing.

Verify: `cargo test -p protocol` — every new type and request round-trips; a Phase 1 request and event still parse unchanged.

Progress: done

Result: `cargo test -p protocol` — 26 passed, 0 failed (new `bot_request_types_round_trip`; `bot.request.send` and `bot.cli.list` in `every_request_round_trips_with_numeric_id`); `cargo build -p daemon` finished with the temporary `invalid_argument` arm that Task 5 replaces; `cargo fmt --all -- --check` clean. Written by DeepSeek V4.1 Flash, reviewed by the orchestrator.

### Task 3 — Request policy and hidden context

Files: `crates/bots/src/request.rs` (new) `::{MAX_DEPTH, MAX_QUEUED, resolve_target, validate_send, request_context, answer_context, marker, line_text}`; `crates/bots/src/lib.rs`

Interfaces: Consumes `BotRecord`, `BotStore`, and the protocol purpose/status; produces the name resolution, the policy checks, the hidden `<bot-request>`/`<bot-request-answer>` blocks, the `bot_request` body marker, and the UI line text.

Change: Resolve a name after NFC normalization and lowercasing against every bot; refuse a self-send, an unknown name (listing the names), a paused target, an empty or over-64-KiB text, a depth above 3, and a queue of 16. Compose the request block with the sender, purpose, depth, request text, and the rules from the design; compose the answer block with the target, purpose, original request, answer or error, and the same rules. Cap each block at 16 KiB and mark a truncated quote. The marker carries `{ id, kind, from, to, purpose, depth }`; `line_text` produces "PM asked Coder 1 (handoff)", "PM told Coder 1", "Coder 1 answered PM (question)", "Coder 1 reported back (handoff)", or "Coder 1 could not answer PM (question)".

Verify: `cargo test -p bots request` — every refusal case; a name with another case or decomposed Unicode resolves; a 64-KiB text is accepted and one byte more is refused; a block over 16 KiB is truncated and marked; each marker kind produces the expected line.

Progress: done

Result: `cargo test -p bots request::` — 6 passed, 0 failed (name resolution with case and Unicode variants, each refusal in order with its exact message, the seven line texts, the marker, both blocks, truncation of oversized blocks keeping 4 KiB of the request); `cargo clippy -p bots --all-targets -- -D warnings` and `cargo fmt --all -- --check` clean. Written by DeepSeek V4.1 Flash; the orchestrator added the 4 KiB request share so an oversized answer cannot drop the original request.

### Task 4 — Chat runtime: origins, FIFO queue, request and answer turns

Files: `crates/bots/src/chat.rs::{TurnOrigin, QueuedTurn, ChatSlot, RunningTurn, ChatManager::send, ChatManager::running_chain, ChatManager::send_request, ChatManager::deliver_answer, ChatManager::fail_requests_to, ChatManager::resume_requests, ChatManager::stop_bot, start_turn, execute_turn, finish_turn}`; `crates/app-core/tests/fixtures/fake_acp_agent.py`

Interfaces: Consumes the store, the policy, and the protocol types; produces the request, status, answer, and error delivery behavior.

Change: Replace the single queued slot with a `VecDeque<QueuedTurn>` that holds one owner message and up to 16 bot requests in arrival order; an owner send is refused only when an owner turn is already queued. Carry `TurnOrigin::{Owner, Request, Answer}` with the depth, chain root, names, purpose, and text or answer. `running_chain` returns the running turn's depth and chain root for a capability; a turn that is not running is refused. `send_request` inserts the row, writes the sender's system "sent" line, writes a status message and marks it delivered with no turn, or marks the request queued/running and appends a request turn. `execute_turn` writes the user message for an owner or request turn (with the marker for a request), skips it for an answer turn, prepends the hidden block, and persists the block as a `context` message. `finish_turn` records the request outcome, writes the answer or error message to the sender, starts or queues the sender's answer turn, then starts the target's next queued turn. `fail_requests_to` fails every queued/running request to a bot and delivers the error answer. `resume_requests` starts queued requests for unpaused targets; `stop_bot` drops the bot's queue. A queued request whose row is gone or is no longer `queued` is skipped. The fake ACP agent gains cases that send a request and answer one.

Verify: `cargo test -p bots chat` — handoff from A starts B's turn and B's final text becomes A's answer turn; an empty answer gets the placeholder; status writes a message, is delivered, and starts no turn, including when the target is busy; two requests queue FIFO and a 17th is refused; an answer turn keeps the chain depth and can send until depth 3; a paused target at dequeue, a deleted target, a deleted sender, a paused sender, a cancelled turn, an errored turn, and a permission card inside a request turn; a restart fails running requests and resumes queued ones; a request turn writes one marked user message and an answer turn writes none; a rename leaves existing request lines unchanged; the hidden blocks are in the prompt and the `context` messages.

Progress: done

Result: `cargo test -p bots` — 102 passed, 0 failed (13 new two-bot tests: handoff and answer turn, empty answer, status without a turn, FIFO queue and the 17th refused, depth limit and answer-turn chain, a finished turn cannot send, paused target at dequeue, target delete, deleted sender, paused sender, cancelled target turn, permission card in a request turn, restart); `cargo test -p bots chat -- --test-threads=4` — 47 passed; `cargo test -p app-core acp` — 51 passed with the new `gate` fixture case; clippy and fmt clean. Written by DeepSeek V4.1 Flash (test 11 uses the fixture's `cancel_once` case because `hang_prompt` never answers `session/cancel`); the orchestrator added clearing every queue in `ChatManager::shutdown` so a cancelled turn starts nothing while the daemon stops (queued rows stay `queued` and resume on open).

### Task 5 — Service, daemon dispatch, and capability policy

Files: `crates/bots/src/service.rs::{BotService::request_send, BotService::cli_roster, BotService::resume_requests, BotService::delete}`; `crates/daemon/src/server.rs::{Connection::dispatch, bot_request_allowed}`; `crates/daemon/src/main.rs`; `crates/daemon/tests/bots_ipc.rs`

Interfaces: Consumes the chat runtime and the store; produces the daemon-facing request and roster API and the startup resume.

Change: `BotService::request_send` verifies the caller's chat belongs to its bot, resolves the target, applies the policy, reads the running chain from the chat runtime, and delegates to `send_request`; `cli_roster` returns every bot's name, agent label, paused flag, turn status, and Needs-you count without home paths or commands. The daemon dispatches `bot.request.send` and `bot.cli.list` only for `Caller::Bot` and refuses the owner with `invalid_argument`; both join `bot_request_allowed`. `BotService::delete` fails every queued/running request to the deleted bot before removing it. `gokod` calls `resume_requests` after open. The IPC suite covers the real `gokod` and fake agent.

Verify: `cargo test -p bots service` and `cargo test -p daemon --test bots_ipc` — a capability sends a handoff to a second bot and receives the answer turn; `bot.cli.list` returns both bots; an owner connection is refused for both requests; self, paused, depth, and queue refusals come back as domain errors; deleting the target fails its requests and answers the senders; a restart resumes a queued request and fails a running one.

Progress: done

Result: `cargo test -p daemon --test bots_ipc` — 15 passed, 0 failed (new: a bot turn hands off and receives the answer with `bot.cli.list`, the owner is refused both requests, self/unknown/paused refusals, deleting the target answers the sender, a restart resumes a queued request); `cargo test -p bots service` — 11 passed; `cargo clippy -p bots -p daemon --all-targets -- -D warnings` clean. Depth and queue-full refusals are covered by the chat tests in Task 4 rather than over IPC. Written by DeepSeek V4.1 Flash, reviewed by the orchestrator.

### Task 6 — CLI: `bot list` and `bot send`

Files: `crates/cli/src/args.rs::{Command::BotList, Command::Send, USAGE, parse}`; `crates/cli/src/commands.rs::{run, print_roster, print_receipt}`; `crates/cli/tests/bots_cli.rs`

Interfaces: Consumes `Request::BotCliList` and `Request::BotRequestSend`; produces the two `gokoc` commands.

Change: Parse `gokoc bot list [--json]` and `gokoc bot send --to <name> --type <status|question|handoff> --text <text> [--json]`, rejecting a missing or unknown flag and an invalid type with exit 2. Call the daemon with the capability token; print one line per bot or the receipt in plain text, and the daemon's object with `--json`. A daemon or domain error exits 1. The usage text lists both commands. The existing commands and exit codes are unchanged.

Verify: `cargo test -p goko-cli` — both commands parse and their usage errors exit 2; a fake daemon returns a roster and a receipt and the output matches; a domain refusal exits 1; the existing command tests still pass.

Progress: done

Result: `cargo test -p goko-cli` — 2 unit and 12 integration tests passed (the parse tests cover both commands, flags in any order, and each usage error; new fake-daemon tests for the roster lines, `--json`, the send receipt, and a refusal exiting 1); `cargo clippy -p goko-cli --all-targets -- -D warnings` clean. Written by DeepSeek V4.1 Flash, reviewed by the orchestrator.

### Task 7 — Preamble, documentation, and wiki delta

Files: `crates/bots/src/preamble.rs::{TOOL_RULES, compose, compose_context}`; `AGENTS.md`; `README.md`; `docs/llm/domains/goko-bots.md` through `document-wiki` applying `delta.md`

Interfaces: Consumes the approved behavior; produces the bot instructions and the updated wiki and repository docs.

Change: Add `gokoc bot list` and `gokoc bot send` to `TOOL_RULES` and the preamble's command list; add a `## Bot requests` section that names the three purposes, the depth, that a question or handoff answer arrives as a new turn, that a status needs no answer, that a request cannot change the bot's settings, and that the owner sees the exchange. Apply `delta.md` with `document-wiki` so `BOT-requests` and `BOT-request-ui` are added and `BOT-capability`, `BOT-chat`, `BOT-cli`, and `BOT-restart` are replaced. Update `AGENTS.md` with the new verification commands and `README.md` with the bot-to-bot commands.

Verify: `cargo test -p bots preamble` — the preamble names both commands, the three purposes, the depth, the answer-as-a-new-turn rule, and the settings rule; `rg -n "BOT-requests|BOT-request-ui" docs/llm/domains/goko-bots.md` finds both; `rg -n "BOT-capability|BOT-chat|BOT-cli|BOT-restart" docs/llm/domains/goko-bots.md` finds the replaced text with `bot.request.send`, `bot.cli.list`, and the request restart.

Progress: done

Result: `cargo test -p bots` — 110 passed (the preamble names `gokoc bot list`, `bot send --to`, `## Bot requests`, depth 3, `<bot-request>`, and the settings rule; the context block carries `gokoc bot send`); `delta.md` merged into `docs/llm/domains/goko-bots.md` (`BOT-requests` and `BOT-request-ui` added; `BOT-capability`, `BOT-chat`, `BOT-cli`, `BOT-restart` replaced; `crates/bots/src/request.rs` in Sources; merge marker added); `validate-llm-wiki.mjs` — 11 files, 98 requirements, 0 errors; README Bots section and AGENTS.md verification updated; `git diff --check` clean. Preamble by DeepSeek V4.1 Flash, docs and wiki by the orchestrator.

### Task 8 — App: request, status, answer, and error lines

Files: `apps/rune/src/bots/chat.rs::{message_view, body_text, bot_request_line}`; `apps/rune/src/view_tests.rs`

Interfaces: Consumes the `bot_request` marker in a `BotMessage` body; produces the Chat lines and labels.

Change: In `message_view`, read `message.body["bot_request"]`; render a centered muted line above the text from the marker's kind, names, and purpose; label a request or answer user message with the sending bot's name and "(bot)" instead of "You"; render an error answer in the danger color. A system "sent" line renders as the centered line only. Messages without the marker keep the current rendering.

Verify: `cargo test -p goko-rune bots` — a request message shows "PM asked Coder 1 (handoff)" and "PM (bot)"; a status message shows "PM told Coder 1"; an answer shows "Coder 1 answered PM (question)" and "Coder 1 (bot)"; a failed answer uses the danger color; an owner message still shows "You".

Progress: done

Result: `cargo test -p goko-rune bots` — 36 passed, 0 failed (new: request line and "PM (bot)" without "You"; status, answer, handoff report, error, and sent lines with the error line in `ink.danger`; an owner message still shows "You"); `cargo clippy -p goko-rune --all-targets -- -D warnings` clean. Written by DeepSeek V4.1 Flash, reviewed by the orchestrator.

### Task 9 — End-to-end flow and app check

Files: `crates/daemon/tests/bots_ipc.rs`; `crates/app-core/tests/fixtures/fake_acp_agent.py`

Interfaces: Consumes every prior task; produces the end-to-end evidence.

Change: Extend `bots_ipc.rs` with the full two-bot flow in a temp `GOKO_HOME` with the fake ACP agent: create PM and Coder 1, send a handoff from PM's turn, observe Coder 1's request turn and answer, observe PM's answer turn, send a status with no turn, queue a request behind a running turn, and restart with one queued and one running request. Run the `agent-desktop` app check from the design on a fresh `target/Goko.app` copy with a unique bundle name: two bots, a handoff, the request line in the target chat, and the answer line in the sender chat, with accessibility-tree or window-screenshot evidence for each step. Do not edit production code in this task.

Verify: `cargo test -p daemon --test bots_ipc` and `cargo test -p goko-cli` pass; the app check reports each step with evidence; `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.

Progress: done

Result: `cargo test -p daemon --test bots_ipc` — 17 passed (new: `a_full_handoff_round_trip_through_gokod` — request and `<bot-request>` context in Coder 1, `sent` line and one `answer` in PM, `<bot-request-answer>` after PM's gate opens, then a `status` from a later PM turn on the same re-armed token is `delivered` with no new turn; `a_capability_works_in_a_later_turn_of_the_session`); `cargo test -p bots` 110 and `cargo test -p app-core acp` 51 still pass with the fixture's new `send` case. App check: a fresh debug bundle `target/b2b-qa/Goko B2B QA.app` (bundle id `dev.goko.rune.b2bqa`, binaries built 20:13 from this tree) launched with `open -n --env GOKO_HOME=/tmp/goko-b2b-qa.w9XDtq`; PM (fixture `send` case, `FAKE_ACP_SEND_TO="Coder 1"`) and Coder 1 created over owner IPC; one owner message to PM. PM's agent ran the bundled `gokoc bot send` (logged exit 0, `request … to Coder 1 (handoff) running`); history: Coder 1 has the `request` message "Please check the build", its `<bot-request>` context and the answer; PM has the `sent` line, one `answer` user message, the `<bot-request-answer>` context and its answer-turn reply. `agent-desktop` (headless, Goko window only) after selecting Bots → PM → Chat found statictext "PM asked Coder 1 (handoff)", "Coder 1 reported back to PM (handoff)", "Coder 1 (bot)", "Plan the release", and "You"; after selecting Coder 1 it found "PM asked Coder 1 (handoff)", "PM (bot)", "Please check the build", and "feat: demo". `agent-desktop screenshot` failed (`AMBIGUOUS_TARGET` by name, then `TIMEOUT` by window id), so the evidence is the accessibility tree. Limit: the fake agent stands in for a real model; a real agent deciding on its own to run `gokoc bot send` is a manual smoke test. Automated part written by DeepSeek V4.1 Flash; the app check was run by the orchestrator.

### Task 10 — Session-scoped capability (runs before Task 9)

Files: `crates/bots/src/capability.rs::{CapabilityRegistry::rearm, CapabilityRegistry::authenticate, CapabilityRegistry::expire_after, tests}`; `crates/bots/src/chat.rs::{ChatSlot, take_live, execute_turn, finish_turn, schedule_idle, ChatManager::stop_bot, ChatManager::restart_bot, ChatManager::shutdown, tests}`

Interfaces: Consumes the chat runtime from Task 4; produces a capability that stays valid for every turn of one ACP session (decision D1).

Change: Keep the live session's token in the chat slot beside the session. When a turn reuses the live session, re-arm its token with the new turn id instead of issuing a new one; when the turn starts a new agent process, issue a token, pass it in the environment, and revoke the previous one. At the end of a turn, start the 60-second grace without forgetting the token; `authenticate` refuses an expired token but keeps it until it is re-armed or revoked. Revoke the token wherever the session closes: the idle close, a restart after a launch change, `stop_bot`, `shutdown`, and a session dropped because its process died.

Verify: `cargo test -p bots capability chat` — an expired token is refused and works again after `rearm` with the new turn id; `revoke` forgets it; a second turn of the same session (grace shortened, so the first turn's grace has passed) authenticates the token from the agent's logged environment as the second turn; an idle close leaves no token in the registry; `cargo test -p daemon --test bots_ipc` still passes `an_expired_capability_fails_the_handshake`.

Progress: done

Result: `cargo test -p bots` — 109 passed, 0 failed, twice (new: an expired token is refused until re-armed, revoke forgets it, a later turn of the same session re-arms the token from the agent's environment with the new turn id while one process runs, an idle close forgets the token, a launch change issues a new token and drops the old one); `cargo test -p daemon --test bots_ipc` — 15 passed including `an_expired_capability_fails_the_handshake`; clippy and fmt clean. Written by DeepSeek V4.1 Flash, reviewed by the orchestrator.

## Files inspected, no change

- `crates/bots/src/item.rs` — items are unchanged; requests do not write items.
- `crates/bots/src/home.rs` — homes and slugs are unchanged; names are resolved, not created.
- `crates/bots/src/capability.rs` — the capability shape is unchanged; the new requests join the allowlist in the daemon.
- `crates/bots/src/launch.rs`, `crates/bots/src/options.rs`, `crates/bots/src/acp_driver.rs` — launch, options, and ACP translation are unchanged; request turns reuse them.
- `crates/app-core/src/acp.rs` — the ACP client is unchanged.
- `crates/client/src/client.rs` — the client transport is unchanged; the CLI reuses it.
- `apps/rune/src/bots/state.rs` — the event and history handling is unchanged; the marker is rendered in `chat.rs`.
- `apps/rune/src/bots/list.rs`, `apps/rune/src/bots/home.rs`, `apps/rune/src/bots/create.rs` — the list, Home, and dialogs are unchanged.
- `docs/llm/domains/gokod-daemon.md`, `docs/llm/domains/rune-chrome.md` — read for transport and view context; the wiki delta targets `goko-bots.md`.

## Approval Gate

Status: approved

Approved by the user on 2026-11-24 ("duyệt code đi") — covers `design.md`, `tasks.md`, and `delta.md` together.

Revision 2026-11-24: Task 10 and the session-scoped capability (D1) were added after the user chose "Token theo session" with the stated scope "thêm 1 task vào change này"; that answer approves the revision.

## Decision Log

- 2026-11-24 — Scope: `status`, `question`, and `handoff` (user answer).
- 2026-11-24 — Worktree: `goko-bot-launch`, on top of change 1 (user answer).
- 2026-11-24 — A request that arrives while the target runs waits in a FIFO queue (user answer).
- 2026-11-24 — Execution: the code is written by DeepSeek V4.1 Flash through the Devin CLI in print mode, one task at a time in this worktree; the orchestrator writes each brief, reviews each diff against the task's Verify, and runs the checks (user instruction).
- 2026-11-24 — Next change: bot code work follows Orca's worker model (a worker in a new git worktree whose result returns to the bot and answers the request it serves); a team template of PM, two Devs, and QC follows it (user answers). Not part of this change.
- 2026-11-24 — D1 (see [decisions.md](decisions.md)): the capability is scoped to the ACP session and re-armed per turn; Task 10 added, `BOT-capability` replacement rewritten (user answer; approves the revision).
