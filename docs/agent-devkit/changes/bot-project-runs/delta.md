# Delta

Merged into docs/llm/: 2026-11-25

## ADDED Requirements

### BOT-project-runs

Page: `docs/llm/domains/goko-bots.md`
Search: checked the current BOT requirements and active deltas; none covers owner-started runs against a registered Git project.

Requirement:

````md
### BOT-project-runs

The system SHALL let the owner start a single-turn project run for a bot by selecting a registered local Git project and base ref and submitting a brief and acceptance criteria; record the resolved base commit, request identity, and worker chat before creating a dedicated worktree; run the worker in that checkout without issuing a bot capability; show the target, status, and transcript; and retain the checkout and persisted output on failure, cancellation, or interruption without automatically resending work or accepting a result.

#### Scenario: Another project is open

- GIVEN project B is open in the editor and registered project A has a valid selected base
- WHEN the owner starts a run in A
- THEN the worker runs in a new worktree for A at the recorded base commit, and neither root checkout receives the task's edits

#### Scenario: The start request is repeated

- GIVEN a start request already has a persisted run
- WHEN the owner repeats its ID with identical inputs or changes the inputs under that ID
- THEN identical inputs return the saved run and changed inputs are refused, with no second worktree or prompt

#### Scenario: The daemon restarts before an outcome is known

- GIVEN a project run was preparing or had an active worker without a terminal journal entry
- WHEN the daemon restarts
- THEN the run is interrupted, its checkout if created and transcript remain available, and the worker prompt is not automatically resent

#### Scenario: The bot finishes

- GIVEN a worker receives its brief and finishes normally
- WHEN the owner opens the run
- THEN its status is ready for review and the owner can inspect the worktree, without an automatic commit, push, or merge by Goko

Evidence: `crates/bots/src/project_runs.rs`, `crates/bots/src/chat.rs`, `crates/app-core/src/worktrees.rs`, `crates/protocol/src/bot.rs`, `crates/daemon/tests/bots_ipc.rs`, `apps/rune/src/bots/project_runs.rs`, `apps/rune/src/view_tests.rs`
````

## MODIFIED Requirements

### BOT-chat

Previously: the chat requirement said every ACP turn runs in the bot home; only Home chat turns currently exist.

Baseline:

````md
### BOT-chat

The system SHALL run one ACP turn at a time per chat in the bot home, persist the user message before prompting, stream `agent_message_chunk` text as `bot.chat.delta`, persist tool calls, tool results, thoughts, and the final text, cap every message body at 1 MiB with a `truncated` marker, queue one owner send while a turn runs and refuse a third owner send with `busy`, queue up to 16 bot requests in arrival order, run a request turn with its hidden request block and one marked user message, run an answer turn with its hidden answer block without appending a second user message, cancel with `session/cancel`, and close an idle session after 30 minutes without a turn or an open permission request.

#### Scenario: A streaming turn

- GIVEN an idle Home chat
- WHEN the owner sends "hello"
- THEN the daemon persists the user message, prompts the agent in the bot home, emits deltas, and persists the final assistant text when the turn ends

#### Scenario: A tool body over 1 MiB

- GIVEN an agent tool call whose body exceeds 1 MiB
- WHEN the turn persists it
- THEN the stored body carries `truncated: true` and the full output is not stored

#### Scenario: A queued send

- GIVEN a running turn
- WHEN the owner sends once more and then a third time
- THEN the second message waits and the third is refused with `busy`

#### Scenario: A queued bot request

- GIVEN a running turn in Coder 1's Home chat
- WHEN two bots each send a question
- THEN both requests wait in arrival order and run one after the other

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/request.rs`, `crates/app-core/src/acp.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`
````

Replacement:

````md
### BOT-chat

The system SHALL run one ACP turn at a time per chat, use the bot home for all Home chat turns, persist the user message before prompting, stream `agent_message_chunk` text as `bot.chat.delta`, persist tool calls, tool results, thoughts, and the final text, cap every message body at 1 MiB with a `truncated` marker, queue one owner send to a running Home chat and refuse a third owner send with `busy`, queue up to 16 bot requests to a Home chat in arrival order, run a request turn with its hidden request block and one marked user message, run an answer turn with its hidden answer block without appending a second user message, cancel with `session/cancel`, and close an idle session after 30 minutes without a turn or an open permission request.

#### Scenario: A streaming turn

- GIVEN an idle Home chat
- WHEN the owner sends "hello"
- THEN the daemon persists the user message, prompts the agent in the bot home, emits deltas, and persists the final assistant text when the turn ends

#### Scenario: A tool body over 1 MiB

- GIVEN an agent tool call whose body exceeds 1 MiB
- WHEN the turn persists it
- THEN the stored body carries `truncated: true` and the full output is not stored

#### Scenario: A queued send

- GIVEN a running Home chat turn
- WHEN the owner sends once more and then a third time
- THEN the second message waits and the third is refused with `busy`

#### Scenario: A queued bot request

- GIVEN a running turn in Coder 1's Home chat
- WHEN two bots each send a question
- THEN both requests wait in arrival order and run one after the other

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/request.rs`, `crates/app-core/src/acp.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`
````
