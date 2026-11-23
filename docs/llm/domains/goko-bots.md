# Goko bots

Bots are persistent agents owned by `gokod`. A bot has a home folder, a purpose
(`SOUL.md`), a memory (`MEMORY.md`, `memory/`), a Home chat, and items. Its turns
run through ACP on the daemon, and `gokoc` is the agent-facing CLI.

## Requirements

### BOT-store

The daemon SHALL own `GOKO_HOME/bot.db` (mode 0600, WAL, foreign keys) with bots,
chats, messages, items, and item events, and SHALL keep the app out of the
database.

#### Scenario: a fresh home

- GIVEN no `bot.db` in `GOKO_HOME`
- WHEN `gokod` starts
- THEN it creates `bot.db` with the schema and mode 0600

#### Scenario: the database cannot open

- GIVEN a directory at `GOKO_HOME/bot.db`
- WHEN `gokod` starts
- THEN it serves terminals, reports the bot service unavailable, and does not
  delete the path

Evidence: `crates/bots/src/store.rs`, `crates/bots/src/schema.rs`,
`crates/daemon/src/main.rs`

### BOT-home

Creating a bot SHALL create `GOKO_HOME/bots/<slug>/` with mode 0700, seed
`SOUL.md`, `MEMORY.md`, and `memory/`, write every file 0600 on Unix, and refuse
a name or purpose with a control character.

#### Scenario: a duplicate slug

- GIVEN a bot named "My Bot"
- WHEN another name slugifies to `my-bot`
- THEN the new home uses `my-bot-2`

#### Scenario: a path escape

- GIVEN a slug containing `..` or a symlink outside the bots root
- WHEN the home is created or removed
- THEN the operation is refused

Evidence: `crates/bots/src/home.rs`, `crates/bots/src/preamble.rs`

### BOT-chat

A chat SHALL run one ACP turn at a time, stream text deltas, persist tool calls
and permissions, queue one further turn, cancel through `session/cancel`, and
refuse empty or over-64 KiB text.

#### Scenario: a permission request

- GIVEN a bot in `ask` mode and an agent permission request
- WHEN the owner chooses an option
- THEN the daemon answers ACP with that option and broadcasts the closed request

#### Scenario: a later turn

- GIVEN a stored ACP session id and an agent advertising `loadSession`
- WHEN the next turn starts
- THEN the daemon calls `session/load` instead of `session/new`

Evidence: `crates/bots/src/chat.rs`, `crates/app-core/src/acp.rs`

### BOT-permissions

The bot SHALL support `ask`, `auto`, and `read-only`: `ask` waits for the owner,
`auto` selects the first allow option, and `read-only` cancels edit, delete,
move, and execute requests.

Evidence: `crates/bots/src/chat.rs`, `crates/protocol/src/bot.rs`

### BOT-cli

`gokoc` SHALL require `GOKO_HOME` and `GOKO_BOT_CAPABILITY`, connect to the
existing daemon, and offer status, item add/list/show/set/comment, and memory
list/forget with exit 0 on success, 1 on a domain error, and 2 on usage.

#### Scenario: outside a turn

- GIVEN no `GOKO_BOT_CAPABILITY`
- WHEN `gokoc` runs
- THEN it exits 2 and prints "run inside a Goko bot turn"

Evidence: `crates/cli/src/main.rs`, `crates/client/src/client.rs`,
`crates/bots/src/capability.rs`

### BOT-daemon

`gokod` SHALL dispatch every `bot.*` request to `BotService`, forward bot events
only to connections whose `events.subscribe` carried `"bots"`, and shut the
service down with the daemon.

Evidence: `crates/daemon/src/server.rs`, `crates/daemon/src/main.rs`

### BOT-ui

The Rune app SHALL offer a Bots view with the bot list, Home items, a Home chat,
a create action, and permission cards, gated on `gokod >= 0.2.0`.

Evidence: `apps/rune/src/bots.rs`, `apps/rune/src/main.rs`,
`apps/rune/src/chrome.rs`, `apps/rune/src/sessions.rs`

## Sources

- `crates/bots/src/store.rs`
- `crates/bots/src/schema.rs`
- `crates/bots/src/home.rs`
- `crates/bots/src/preamble.rs`
- `crates/bots/src/capability.rs`
- `crates/bots/src/chat.rs`
- `crates/bots/src/service.rs`
- `crates/protocol/src/bot.rs`
- `crates/protocol/src/message.rs`
- `crates/app-core/src/acp.rs`
- `crates/client/src/client.rs`
- `crates/cli/src/main.rs`
- `crates/daemon/src/main.rs`
- `crates/daemon/src/server.rs`
- `apps/rune/src/bots.rs`
- `apps/rune/src/main.rs`
- `apps/rune/src/chrome.rs`
- `apps/rune/src/sessions.rs`
