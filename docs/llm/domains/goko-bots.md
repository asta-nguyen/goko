# Goko bots

A bot is a named agent with a home folder, a purpose (`SOUL.md`), a memory
(`MEMORY.md` and `memory/`), a Home chat, and an item list. It runs on one of
the ACP agents configured in Settings, in its own home, and acts as the owner.
`gokod` owns the bot store, homes, and chat runtime; the app renders the Bots
view and never opens `bot.db`.

Phase 1 covers the core and interactive chat. Automations, workers, GitHub and
Linear reach, and parity extras are later phases; the tables and events they
need are reserved in the same schema.

## Requirements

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

### BOT-home

The system SHALL create `GOKO_HOME/bots/<slug>/` with mode 0700 and seed `SOUL.md`, `MEMORY.md`, and `memory/` (files 0600 on Unix), deriving the slug from the name lowercased to `[a-z0-9-]`, suffixed `-2`, `-3` for a collision and `-bot` for a Windows device name, and refusing a name or purpose with a control character or line break.

#### Scenario: Two names that slugify the same

- GIVEN a bot named `Scout`
- WHEN a second bot named `Scout!` is created
- THEN its home is `GOKO_HOME/bots/scout-2/` and the first home is untouched

#### Scenario: An empty purpose

- GIVEN a bot created with no purpose
- WHEN its `SOUL.md` is read
- THEN it says "This bot has no purpose yet."

Evidence: `crates/bots/src/home.rs`, `crates/bots/src/service.rs`, `crates/bots/src/preamble.rs`

### BOT-items

The system SHALL store per-bot numbered items with `planned`, `in_progress`, `needs_you`, `waiting`, `done`, and `cancelled` statuses, an append-only event log of comments and status changes with the author (`bot` or `owner`), `closed_at` set on close and cleared on reopen, and the owner restricted to `done` and `cancelled`; `waiting` is reserved for Phase 2 automations.

#### Scenario: The owner closes an item

- GIVEN a bot item in `needs_you`
- WHEN the owner chooses Close in Home
- THEN the item is `done`, `closed_at` is set, and a status event names the owner

#### Scenario: The owner cannot start work

- GIVEN a bot item
- WHEN the owner tries to set `in_progress`
- THEN the daemon refuses with `invalid_argument`

Evidence: `crates/bots/src/item.rs`, `crates/bots/src/store.rs`, `crates/bots/src/service.rs`

### BOT-permissions

The system SHALL answer ACP permission requests by the bot's mode: `ask` waits for the owner and shows a card, `auto` answers the first allow option without asking, and `read-only` denies `edit`, `delete`, `move`, and `execute` while allowing reads. A card survives an app disconnect, the first answer wins, and a turn end closes every card.

#### Scenario: The owner allows an edit

- GIVEN an `ask` bot whose agent requests permission to edit
- WHEN the owner answers with the allow option
- THEN the daemon writes that option to the agent and the turn continues

#### Scenario: Read-only denies an edit

- GIVEN a `read-only` bot
- WHEN the agent requests permission for an `edit`
- THEN the daemon chooses a reject option (or cancels) and the turn ends as the agent decides

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/capability.rs`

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

### BOT-ui

The system SHALL add a Bots segment beside Terminal and Editor, render a bot list with agent, status, and Needs-you badge, Home with Needs-you/In progress/Planned/Closed groups and item actions, Chat with streamed Markdown, tool cards (20 lines or 8 KiB before Show more), permission cards, a composer (Enter sends, Shift+Enter inserts a newline), Stop and a queued indicator, create/edit/delete dialogs, and disable the segment with an explanation when `gokod` is older than 0.2.0.

#### Scenario: An old daemon

- GIVEN `gokod` 0.1.x
- WHEN the app opens
- THEN the Bots segment is disabled and explains that a newer daemon is needed

#### Scenario: A permission card

- GIVEN an `ask` bot waiting on a permission request
- WHEN the owner opens Chat
- THEN the card lists the ACP options and the first answer closes it

Evidence: `apps/rune/src/bots.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/list.rs`, `apps/rune/src/bots/home.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/create.rs`, `apps/rune/src/view_tests.rs`, `apps/rune/src/chrome.rs`

## Sources

- `crates/bots/src/lib.rs`
- `crates/bots/src/store.rs`
- `crates/bots/src/schema.rs`
- `crates/bots/src/home.rs`
- `crates/bots/src/preamble.rs`
- `crates/bots/src/chat.rs`
- `crates/bots/src/capability.rs`
- `crates/bots/src/item.rs`
- `crates/bots/src/service.rs`
- `crates/client/src/lib.rs`
- `crates/client/src/client.rs`
- `crates/cli/src/main.rs`
- `crates/cli/src/args.rs`
- `crates/cli/src/commands.rs`
- `crates/cli/tests/bots_cli.rs`
- `crates/protocol/src/bot.rs`
- `crates/app-core/src/acp.rs`
- `crates/app-core/tests/fixtures/fake_acp_agent.py`
- `crates/daemon/src/auth.rs`
- `crates/daemon/src/server.rs`
- `crates/daemon/src/main.rs`
- `crates/daemon/tests/bots_ipc.rs`
- `apps/rune/src/bots.rs`
- `apps/rune/src/bots/state.rs`
- `apps/rune/src/bots/list.rs`
- `apps/rune/src/bots/home.rs`
- `apps/rune/src/bots/chat.rs`
- `apps/rune/src/bots/create.rs`
- `apps/rune/src/view_tests.rs`
- `apps/rune/src/chrome.rs`
