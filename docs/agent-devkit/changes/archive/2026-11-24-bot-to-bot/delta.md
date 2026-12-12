# Delta

Merged into docs/llm/: 2026-11-24

## ADDED Requirements

### BOT-requests

Page: `docs/llm/domains/goko-bots.md`

Search: checked every page with prefix BOT in `docs/llm/domains/`; no existing requirement covers bot-to-bot requests.

Requirement:

````md
### BOT-requests

The system SHALL let a bot turn send a `status`, `question`, or `handoff` request to another bot on the same daemon by name, identified by its capability, refusing a self-send, an unknown name, a paused target, an empty or over-64-KiB text, a depth above 3, a target queue of 16 requests, and a sender turn that is not running; write a `status` as a user message in the target's Home chat with no turn and no answer; run a `question` or `handoff` as a request turn whose final text is the answer, persist the request and answer in both chats with a `bot_request` body marker, start or queue an answer turn in the sender's chat, and never change the target's purpose, model, effort, permission mode, or paused flag.

#### Scenario: A handoff is answered

- GIVEN bots PM and Coder 1 on one daemon, both idle
- WHEN PM runs `gokoc bot send --to "Coder 1" --type handoff --text "Fix the failing test"`
- THEN Coder 1's Home chat shows the request, Coder 1 takes a turn, its final text appears in PM's Home chat, and PM takes an answer turn

#### Scenario: Status starts no turn

- GIVEN an idle bot Coder 1
- WHEN PM sends `--type status --text "CI is green"`
- THEN Coder 1's chat shows "PM told Coder 1" and no turn starts

#### Scenario: A busy target queues

- GIVEN Coder 1 is running a turn
- WHEN PM sends a question
- THEN the receipt says `queued`, the request waits in Coder 1's queue, and it runs after the current turn

#### Scenario: The depth limit

- GIVEN a bot turn at depth 3
- WHEN it sends any request
- THEN the daemon refuses it and the error names the depth limit

#### Scenario: A paused or deleted target

- GIVEN a request queued for Coder 1
- WHEN Coder 1 is paused before the request runs, or is deleted
- THEN the request fails and PM's chat gets an error answer

#### Scenario: The owner sees both sides

- GIVEN PM asked Coder 1 a question
- WHEN the owner opens either Home chat
- THEN the request line appears in Coder 1's chat and the answer line appears in PM's chat

#### Scenario: A restart

- GIVEN one queued and one running request when `gokod` stops
- WHEN it opens again
- THEN the running request fails with an error answer and the queued request runs for an unpaused target

Evidence: `crates/bots/src/request.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/bots/src/store.rs`, `crates/bots/src/schema.rs`, `crates/protocol/src/bot.rs`, `crates/daemon/src/server.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `apps/rune/src/bots/chat.rs`
````

### BOT-request-ui

Page: `docs/llm/domains/goko-bots.md`

Search: checked every page with prefix BOT in `docs/llm/domains/`; `BOT-ui` is owned by the open bot-agent-launch change, so the request lines get their own requirement.

Requirement:

````md
### BOT-request-ui

The system SHALL render a bot request, status, answer, or error line in the Chat tab from the message body's `bot_request` object, centred and muted, naming both bots and the purpose, labelling the request or answer text with the sending bot's name and "(bot)" instead of "You", and showing a failed answer in the danger colour.

#### Scenario: A request line

- GIVEN Coder 1 received a handoff from PM
- WHEN the owner opens Coder 1's Chat
- THEN a centred line says "PM asked Coder 1 (handoff)" and the request text is labelled "PM (bot)"

#### Scenario: An answer line

- GIVEN PM received Coder 1's answer to its question
- WHEN the owner opens PM's Chat
- THEN a centred line says "Coder 1 answered PM (question)" and the answer text is labelled "Coder 1 (bot)"

#### Scenario: A failed answer

- GIVEN Coder 1's turn failed while answering PM
- WHEN the owner opens PM's Chat
- THEN a centred line says "Coder 1 could not answer PM (question)" in the danger colour

Evidence: `apps/rune/src/bots/chat.rs`, `apps/rune/src/view_tests.rs`
````

## MODIFIED Requirements

### BOT-capability

Previously: allowed only the item, memory, and status requests.

Baseline:

````md
### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character run-scoped capability in `Hello`, never the daemon token, keep it in memory keyed to the bot, chat, and turn, revoke it 60 seconds after the turn ends, and allow it only `bot.cli.status`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, and `bot.memory.forget`, resolving an empty `bot_id` from the capability and refusing another bot's id.

#### Scenario: A bot capability asks for items

- GIVEN a live capability for bot A
- WHEN `gokoc bot item list` sends `bot.item.list` with an empty `bot_id`
- THEN the daemon resolves bot A and returns its items

#### Scenario: A revoked capability

- GIVEN a capability whose turn has ended and grace has passed
- WHEN it opens a connection
- THEN the handshake fails with `auth_failed`

Evidence: `crates/bots/src/capability.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`
````

Replacement:

````md
### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's agent process starts, keep it in memory keyed to the bot, the chat, and the current turn, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, and allow it only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, resolving an empty `bot_id` from the capability and refusing another bot's id.

#### Scenario: A bot capability asks for items

- GIVEN a live capability for bot A
- WHEN `gokoc bot item list` sends `bot.item.list` with an empty `bot_id`
- THEN the daemon resolves bot A and returns its items

#### Scenario: A bot capability sends a request

- GIVEN a live capability for bot A's running turn
- WHEN `gokoc bot send --to B --type question --text "Ready?"` sends `bot.request.send`
- THEN the daemon records bot A as the sender and returns a receipt

#### Scenario: An owner connection asks for a bot request

- GIVEN an owner connection with the daemon token
- WHEN it sends `bot.request.send`
- THEN the daemon refuses with `invalid_argument`

#### Scenario: A revoked capability

- GIVEN a capability whose turn has ended and grace has passed
- WHEN it opens a connection
- THEN the handshake fails with `auth_failed`

#### Scenario: A later turn of the same session

- GIVEN a bot whose first turn ended more than 60 seconds ago and whose agent session is still open
- WHEN the owner sends another message and the agent runs `gokoc bot status` with the token from its environment
- THEN the daemon accepts it and reports the new turn id

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`
````

### BOT-chat

Previously: one queued send per chat and no request or answer turns.

Baseline:

````md
### BOT-chat

The system SHALL run one ACP turn at a time per chat in the bot home, persist the user message before prompting, stream `agent_message_chunk` text as `bot.chat.delta`, persist tool calls, tool results, thoughts, and the final text, cap every message body at 1 MiB with a `truncated` marker, queue one send while a turn runs and refuse a third with `busy`, cancel with `session/cancel`, and close an idle session after 30 minutes without a turn or an open permission request.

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

Evidence: `crates/bots/src/chat.rs`, `crates/app-core/src/acp.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`
````

Replacement:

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

### BOT-cli

Previously: `bot status`, item, and memory commands only.

Baseline:

````md
### BOT-cli

The system SHALL provide `gokoc` with `bot status`, `bot item add|list|show|set|comment`, and `bot memory list|forget`, requiring `GOKO_HOME` and `GOKO_BOT_CAPABILITY` (exit 2 otherwise), never starting a daemon, printing plain text by default and the daemon's result object with `--json` on the list commands, and exiting 0 on success, 1 on a daemon or domain error, and 2 on usage.

#### Scenario: Outside a bot turn

- GIVEN no `GOKO_BOT_CAPABILITY`
- WHEN `gokoc bot status` runs
- THEN it exits 2 with "run inside a Goko bot turn"

#### Scenario: Memory forget with several matches

- GIVEN `MEMORY.md` with two lines containing the fact
- WHEN `gokoc bot memory forget --fact` runs
- THEN it exits 1 and lists the candidate lines

Evidence: `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/cli/tests/bots_cli.rs`, `crates/client/src/client.rs`
````

Replacement:

````md
### BOT-cli

The system SHALL provide `gokoc` with `bot status`, `bot list`, `bot send`, `bot item add|list|show|set|comment`, and `bot memory list|forget`, requiring `GOKO_HOME` and `GOKO_BOT_CAPABILITY` (exit 2 otherwise), never starting a daemon, printing plain text by default and the daemon's result object with `--json` on the list and send commands, and exiting 0 on success, 1 on a daemon or domain error, and 2 on usage.

#### Scenario: Outside a bot turn

- GIVEN no `GOKO_BOT_CAPABILITY`
- WHEN `gokoc bot status` runs
- THEN it exits 2 with "run inside a Goko bot turn"

#### Scenario: Memory forget with several matches

- GIVEN `MEMORY.md` with two lines containing the fact
- WHEN `gokoc bot memory forget --fact` runs
- THEN it exits 1 and lists the candidate lines

#### Scenario: List and send

- GIVEN a bot turn with two bots on the daemon
- WHEN `gokoc bot list` and `gokoc bot send --to Coder-1 --type question --text "Ready?"` run
- THEN the list prints both names and the send prints a receipt with `queued` or `running`

#### Scenario: A refused send

- GIVEN a bot turn
- WHEN `gokoc bot send --to PM --type status --text "hi"` names the sender itself
- THEN it exits 1 and the error names the self-send refusal

Evidence: `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/cli/tests/bots_cli.rs`, `crates/client/src/client.rs`
````

### BOT-restart

Previously: only running turns were reconciled on open.

Baseline:

````md
### BOT-restart

The system SHALL keep `bot.db` and bot homes across app and daemon restarts, mark a turn that was running when the daemon stopped as `interrupted`, keep the user message while the partial assistant text is lost, and start a new session on the next send; a `bot.db` that cannot be opened leaves terminals working and `bot.*` returning `internal` with a hint.

#### Scenario: A daemon restart mid-turn

- GIVEN a turn was running when `gokod` stopped
- WHEN the daemon opens again and the app loads the chat
- THEN the journal ends with an `interrupted` turn and the next send starts a new session

#### Scenario: A corrupt database

- GIVEN a directory named `bot.db`
- WHEN `gokod` starts
- THEN `system.health` still answers and `bot.list` returns `internal` with a hint

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/main.rs`, `crates/daemon/tests/bots_ipc.rs`
````

Replacement:

````md
### BOT-restart

The system SHALL keep `bot.db` and bot homes across app and daemon restarts, mark a turn that was running when the daemon stopped as `interrupted`, keep the user message while the partial assistant text is lost, start a new session on the next send, mark a running bot request `failed` with an error answer to its sender, and start the queued bot requests for unpaused targets whose Home chat is idle; a `bot.db` that cannot be opened leaves terminals working and `bot.*` returning `internal` with a hint.

#### Scenario: A daemon restart mid-turn

- GIVEN a turn was running when `gokod` stopped
- WHEN the daemon opens again and the app loads the chat
- THEN the journal ends with an `interrupted` turn and the next send starts a new session

#### Scenario: A restart with bot requests

- GIVEN one queued and one running bot request when `gokod` stops
- WHEN it opens again
- THEN the running request's sender gets an error answer and the queued request starts

#### Scenario: A corrupt database

- GIVEN a directory named `bot.db`
- WHEN `gokod` starts
- THEN `system.health` still answers and `bot.list` returns `internal` with a hint

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/main.rs`, `crates/daemon/tests/bots_ipc.rs`
````
