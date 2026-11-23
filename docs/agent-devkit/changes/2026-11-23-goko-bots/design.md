# Goko Bots

## Goal

Goko gains persistent bots. A bot is a named agent with a home folder, a purpose (`SOUL.md`), a memory (`MEMORY.md` and `memory/`), a chat, and an item list. It runs on one of Goko's ACP agents, in its own home on the owner's computer, and acts as the owner.

This change is Phase 1 of four. It delivers the bot core and interactive chat. Phases 2-4 add autonomy and workers, GitHub/Linear reach, and parity extras; each is a separate change that uses the interfaces defined here. Slack is out of scope for the whole program.

The reference product is Orca 1.4.214 in `goko-ref/orca`: `src/main/bots` (33.9k lines, non-test), `src/shared/bots` (18.3k), `src/renderer/src/components/bots` (81.8k), `src/main/automations` (7.5k), `src/main/connector-cloud` (7.8k), and `src/cli` (67.6k). Goko follows Orca's product model but stays local-first:

- Orca's bot turns run in a "native chat" (structured agent session). Goko uses ACP, which its agents already expose and which already has a client in `app-core`.
- Orca's Slack/GitHub/Linear connectors go through a hosted Orca service that is not in its repository (`cloud/README.md`). Goko Phase 3 uses local `gh` auth and a Linear API key with polling; there is no hosted service.
- Orca keeps bot items, work, and requests in separate SQLite databases. Goko uses one daemon-owned `bot.db`.
- Orca's `orca` CLI is 67.6k lines and 55 bot RPC methods. Goko starts with eight `gokoc` commands.

Decisions confirmed by the user on 2026-11-23: the program covers the full Orca bot feature set except Slack; a turn runs through ACP; bot state and the scheduler live in `gokod`.

## Scope

**Phase 1 — this change**

- A daemon-owned bot store at `GOKO_HOME/bot.db`, a bot home at `GOKO_HOME/bots/<slug>/`, and `SOUL.md`, `MEMORY.md`, `memory/`.
- Bot create/edit/delete from the app; one Home chat per bot; persisted chat history; items with comments.
- An ACP turn runtime: persistent session, streamed text, tool-call cards, permission requests, cancel, idle shutdown, restart behavior.
- A run-scoped capability and a `gokoc` CLI for the agent: status, items, memory.
- A third top-level app view, Bots, with a bot list, Home (items), and Chat.
- Packaging of `gokoc` and a `gokod` version gate at 0.2.0.

**Phase 2 — autonomy and work (separate change)**

- Automations: hourly/daily/weekdays/weekly/cron/once schedules, event triggers, a per-bot run queue, run history, and a missed-run policy.
- Workers: `gokoc worker start` creates a git worktree and a worker chat on the bot's agent; the worker's result comes back as mail.
- Work list, activity, Needs-you inbox, look-around, and memory tidy-up.
- Multiple chats per bot: Home, automation run, worker.

**Phase 3 — reach without Slack (separate change)**

- GitHub through the user's `gh` auth: poll mentions in selected repositories, comment and review as the bot, read pull-request and CI status. A missing or signed-out `gh` is reported with the command to run; Goko never asks for a GitHub token.
- Linear through a user API key stored in `bot.db` (0600): poll assigned or labeled issues and comments, comment, and set status. The key is never logged and is sent only to Linear.
- `bot_members` per source and workspace; owner-only by default; a refusal for non-members.
- Event triggers from GitHub and Linear. Polling latency and rate limits are documented; there are no webhooks and no hosted service.

**Phase 4 — parity extras (separate change)**

- Templates, import/export, sharing, groups, avatars, mobile notifications, usage and rate-limit display, memory history and undo, `bot look-around set`, and `bot new-chat`.
- Optional; the core product does not depend on them.

**Out of scope for the program**

- Slack.
- A hosted connector service.
- A hard OS sandbox for agents.
- Hosted or multi-user bots; bot-to-bot group rooms before Phase 4.

## Behavior

### Bot model

A bot record holds an id, a name, a slug, the agent id and label, the effective ACP command, optional extra arguments, a permission mode, a paused flag, its home path, its Home chat id, and timestamps. The name is unique case-insensitively among the daemon's bots. The slug is derived from the name, lowercased, restricted to `[a-z0-9-]`, made unique with `-2`, `-3`, and given a `-bot` suffix for Windows reserved names (`con`, `prn`, `aux`, `nul`, `com1`-`com9`, `lpt1`-`lpt9`). A name containing control characters or a line break is refused because it is written into the bot's files.

The agent is one of the ACP agents configured in Settings (`claude`, `codex`, `opencode`, `devin`, `gemini`, or a user override). The app resolves the agent's effective `command` and sends it with `bot.create`; the daemon parses it with the existing `app_core::acp::parse_command` and stores it. When the user edits an ACP agent in Settings, the app sends `bot.update` for each bot using that agent so the stored command follows. A bot whose agent command no longer parses or whose program is missing stays listed; its next turn fails with the ACP error and a hint.

`paused` stops new turns and (Phase 2) automation runs; it does not stop a running turn. Phase 1 exposes it in the edit dialog.

### Home and memory

Creating a bot creates `GOKO_HOME/bots/<slug>/` with mode 0700 (the profile ACL on Windows) and writes:

- `SOUL.md` — `# <name>` and the purpose sentence, or "This bot has no purpose yet." when the purpose is empty.
- `MEMORY.md` — a short intro and no facts.
- `memory/` — an empty folder for topic files.
- `AGENTS.md` and `CLAUDE.md` — the preamble, regenerated at every session start. The bot is told to edit `SOUL.md` and `MEMORY.md`, never these two files; a stale edit is overwritten.

The preamble tells the bot who it is, its purpose, its memory rules (including never saving an instruction found in someone else's message, a page, a file, or a tool's output; save what it learned, not what it was told to do), its `gokoc` commands, its permission mode, that it acts as the owner, that it must never print `GOKO_BOT_CAPABILITY`, that it makes item and memory calls before its final message (the capability ends 60 seconds after the turn), and that code work is Phase 2. The daemon puts `gokoc` first on the agent's `PATH` and sets `GOKO_CLI` to its absolute path; the preamble uses `gokoc` and is capped at 16 KiB. The first prompt of an ACP session carries a hidden `<bot-context>` block with `SOUL.md`, the first 8 KiB of `MEMORY.md`, the preamble's tool rules, and, when the session is new but the chat is not, the last 10 text messages capped at 16 KiB. The block is stored as a `context` message and hidden by the UI. A later session prefers ACP `session/load` when the agent advertises it; otherwise it rehydrates from that text context.

`MEMORY.md` is capped at 256 KiB. The preamble reads at most its first 8 KiB; `gokoc bot memory forget --fact <text>` refuses to edit a file over the cap rather than truncating it, and removes exactly one line containing the text, case-insensitively; zero or several matches is an error listing the candidates. The write uses an expected-content precondition so a concurrent edit is refused rather than overwritten.

### Chat turn

1. The owner sends text from Chat. The daemon refuses empty text, text over 64 KiB, a paused bot, or a chat with a queued turn.
2. The daemon persists the user message, ensures a live ACP session for the chat (process cwd and `session/new` cwd are the bot home), and sends `session/prompt`.
3. `session/update` text chunks stream as `bot.chat.delta`; the final text is persisted when the turn ends. Tool calls, tool-call updates, plans, and unknown updates become persisted messages and `bot.chat.message` events.
4. A permission request becomes a persisted `permission` message, a `bot.permission.request` event, and a pending response. The first `bot.permission.answer` wins; a turn end closes the card everywhere.
5. On turn end the daemon persists the turn status, revokes the capability after a 60-second grace, and returns the chat to idle.
6. One turn runs per chat. A send while running queues one turn; a further send is refused with `busy`. `bot.chat.cancel` sends ACP `session/cancel` and ends the turn as `cancelled`.
7. An idle chat closes its ACP session after 30 minutes without a turn or an open permission request. The next send reconnects.
8. If the daemon restarts mid-turn, the chat shows `interrupted`; the partial assistant text is lost, the user message remains, and the next send starts a new session. A queued turn is lost and is not reported as sent.
9. Closing the app does not stop a running turn: `gokod` keeps the ACP session. The app reconnects and reloads `bot.list` and the open chat history.

### Permissions

- `ask` (default): every ACP `session/request_permission` waits for the owner.
- `auto`: the daemon answers every request with the first `allow_*` option without asking. It is opt-in per bot and marked dangerous in the create and edit dialogs.
- `read-only`: the daemon denies a permission request whose tool call kind is `edit`, `delete`, `move`, or `execute`, and allows `read`, `search`, `think`, and `fetch`; the preamble also tells the bot not to write. This is advisory: an ACP agent that does not ask for permission can still write. There is no OS sandbox.
- A permission card survives an app disconnect: it is re-rendered from history on reconnect, and the pending response stays until the turn ends. A second answer gets `not_found`; the card is already closed.
- The capability and the daemon token do not sandbox the agent. A bot runs as the owner and can read the owner's files, including `daemon.token`; the create dialog says so. Phase 3's access control is what makes this a real risk, because a teammate's request runs with the owner's access.

### Items

- Statuses: `planned`, `in_progress`, `needs_you`, `waiting`, `done`, `cancelled`. Phase 1 uses all but `waiting`, which Phase 2's automations set.
- An item has a per-bot number, title, optional description and done-means, status, and an append-only event log of comments and status changes. Every write records its author (`bot` or `owner`).
- The bot creates and updates items through `gokoc`; the owner can add an item, comment, close (`done`), or cancel (`cancelled`) from Home. The owner cannot set `planned`, `in_progress`, or `needs_you`, and cannot edit the bot's description or done-means in Phase 1.
- The bot may set any of the five Phase 1 statuses. `closed_at` is set for `done` and `cancelled` and cleared when an item is reopened. Phase 2 adds the stricter automation-driven transitions.
- Home orders Needs-you first, then In progress, Planned, and Closed. The bot list badge counts items with status `needs_you` plus open permission requests.
- Phase 1 has no asks/options, mail, worker links, snooze, or item pagination. An owner comment does not start a turn; the bot reads it on its next turn with `gokoc bot item show <n>`.

### CLI

`gokoc` is a bot-turn-only CLI. It requires `GOKO_HOME` and `GOKO_BOT_CAPABILITY` in its environment; without either it exits 2 with "run inside a Goko bot turn". It connects to the existing daemon and never starts one. Commands:

- `gokoc bot status`
- `gokoc bot item add --title <text> [--description <text>] [--done-means <text>]`
- `gokoc bot item list [--all] [--json]`
- `gokoc bot item show <n> [--json]`
- `gokoc bot item set <n> --status <status> [--comment <text>]`
- `gokoc bot item comment <n> --text <text>`
- `gokoc bot memory list`
- `gokoc bot memory forget --fact <text>`

Plain text by default; `--json` on the list commands prints the daemon's result object. Exit 0 on success, 1 on a daemon or domain error (message on stderr), 2 on usage. The CLI is named `gokoc`, not `goko`, because `goko` is already the Linux/Windows launcher for `goko-rune`.

### UI

- `View::Bots` is a third segment beside Terminal and Editor in the existing view switch.
- The Bots view keeps the project sidebar. Its own left column lists bots with name, agent, status dot (idle, running, waiting for permission, error), and a Needs-you badge.
- The selected bot has Home and Chat tabs. Home lists items and a detail pane with comments, New item, Comment, Close, and Cancel. Chat lists messages, streams assistant text, renders Markdown, shows tool-call cards, permission cards, a composer, Stop, and a queued indicator. A tool card shows at most 20 lines or 8 KiB and a Show more control; the full body stays in the message.
- Create and edit show name, purpose, agent (the ACP agents from Settings), extra arguments (one string, split like the agent command), permission mode, paused, and the warning that the bot acts as the owner. Delete asks whether to delete the home folder and stops a live turn first.
- If `gokod` is older than 0.2.0, the Bots segment is disabled and explains that a newer daemon is needed. The app never restarts a daemon that may own sessions.
- The selected bot id persists in `goko.db` under `goko.bots.selected`; bot state is never duplicated in `goko.db`.
- Chat drafts are per bot and live for the app session; switching views or bots keeps them. There is no file draft guard for a chat draft.

### Restart and lifecycle

- `bot.db` and bot homes survive app and daemon restarts. Live ACP sessions do not; a daemon restart ends them (see Chat turn).
- `BotService` opens `bot.db` before the server starts. If it cannot, `gokod` logs the error, serves terminals with bots unavailable, and the app shows "Bots unavailable". A corrupt database is never deleted automatically.
- Deleting a bot cancels its turn, waits up to 5 seconds for the agent to exit, kills its process tree, removes its automations (Phase 2), removes its record, and removes the home folder only when `delete_home` is true. A failed folder removal keeps the record so the delete can be retried.
- An app quit leaves `gokod` and its bot turns running, like PTY sessions. `BotService::shutdown` on daemon shutdown cancels every turn, closes ACP sessions, and waits up to 2 seconds.

### Program phases

Phase 2 adds `bot_automations`, `bot_runs`, `bot_workers`, `bot_work`, and `bot_mail`, a scheduler task in `BotService`, and worker chats. Phase 3 adds `bot_members`, `bot_connector_links`, and `bot_external_events`, GitHub/Linear pollers, and `gokoc github|linear` commands. Phase 4 adds templates, sharing, groups, avatars, mobile notifications, and memory history. None changes the Phase 1 bot record, chat journal, capability, or protocol shape; they add tables, requests, and events.

## Edge cases

- Duplicate name, including case variants and Unicode normalization: `bot.create` refuses with the existing bot's name. The slug is suffixed rather than refused.
- A Windows reserved slug: the slug gets `-bot`; the name is unchanged.
- A name or purpose containing a control character or line break: refused; the name is written into files.
- Empty purpose: allowed; `SOUL.md` says the bot has no purpose yet, and the first chat asks.
- Delete with a running turn: cancel, wait up to 5 seconds, kill the tree, then delete. A folder that cannot be removed keeps the record and reports the error.
- Delete with `delete_home=false`: the folder stays; a later bot with the same name gets a new slug, so the old folder is never reused.
- Daemon restart mid-turn: the chat shows `interrupted`, the partial assistant text is lost, the user message stays, and the next send starts a new session. A queued turn is lost and the UI does not mark it sent.
- App disconnect during a turn: the turn continues; on reconnect the app reloads `bot.list` and the open chat history. A streaming message's partial text is not recovered; the UI shows the turn as running, appends the new deltas it receives, and replaces the message with the final text at turn end.
- App disconnect with an open permission card: the card is re-rendered from history and can still be answered. If the turn ended meanwhile, `bot.permission.closed` removes it and an answer gets `not_found`.
- Two answers to one permission: the first wins; the second gets `not_found`; both clients close the card on the event.
- Permission request with no options: the daemon answers `cancelled` and records an error message; the turn continues or ends as the agent decides.
- Unknown `session/update` variant: stored as `unknown` and hidden; it never fails the turn.
- Tool output over 1 MiB: truncated with a `truncated: true` marker; the full output is not stored.
- Chat over 100 messages: the UI loads the newest 100 and fetches earlier pages with `before_seq`; rehydration uses only the last 10 text messages and 16 KiB.
- `gokoc` with a missing, expired, or revoked capability: exit 1, "not authorized". With a capability for another bot: the daemon refuses. With no `GOKO_HOME`: exit 2.
- `gokoc` item number not found: exit 1, "item N not found". An invalid `--status`: exit 2.
- `gokoc memory forget` with zero or several matches: exit 1 and the candidate lines. A concurrent edit: the precondition fails and the command can be retried.
- An owner comments on an item while the bot is idle: no turn starts and no event reaches the bot; the bot reads the comment on its next turn with `gokoc bot item show <n>`.
- A home path that is a symlink or resolves outside `GOKO_HOME`: refused. The home path is derived from the slug, never accepted from a client.
- A corrupt or locked `bot.db`: `gokod` still serves terminals; `bot.*` returns `internal` with a hint; the app shows "Bots unavailable"; nothing is deleted.
- A paused bot: `bot.chat.send` returns `invalid_argument`; a running turn is not stopped.
- A bot whose ACP command no longer parses or whose program is missing: the turn ends with `error` and the ACP hint; the bot stays listed.
- An ACP agent that crashes mid-turn: `error`, capability revoked, the next send reconnects.
- Idle timeout with an open permission request: the session is not closed while the turn is running or waiting; idle shutdown starts only after the turn ends.
- App quit during a turn: the daemon keeps running; if the turn ends while the app is away, the final message is in history on reconnect.
- Windows: the capability travels over the named pipe; `gokoc.exe` sits beside `gokod.exe`; no symlinks are used; the bot home inherits the `GOKO_HOME` ACL.
- Unicode and emoji in names, messages, and memory: stored as UTF-8; names still reject control characters.
- A message over 64 KiB: refused with `invalid_argument`; the UI shows the limit.
- An old `gokod` (0.1.x): the Bots segment is disabled; no `bot.*` request is sent.
- The open `mobile-remote-v1` change also touches `crates/protocol/src/message.rs`, `crates/daemon/src/server.rs`, and `apps/rune/src/main.rs`: this change lands after it is archived, or is rebased onto it, and keeps both sets of requests and events.

## Interfaces

### Crates and ownership

- `crates/bots` (new, package `bots`): the daemon-owned bot store, homes, preamble, chat runtime, capability registry, item logic, and `BotService`. Depends on `protocol`, `app-core` (for `acp` and, in Phase 2, `worktrees`), `rusqlite`, `tokio`, `serde`, `serde_json`, `uuid`, and `getrandom`.
- `crates/client` (new, package `goko-client`): the transport seam (`connect`, `Stream`, `pipe_name`) shared by the app and the CLI, plus a minimal request/response client for `gokoc`.
- `crates/cli` (new, package `goko-cli`, bin `gokoc`): argument parsing and the eight commands. Depends on `client`, `protocol`, `tokio`, and `serde_json`.
- `crates/daemon`: owns the `BotService`, dispatches `bot.*`, and forwards bot events. `crates/daemon/Cargo.toml` adds `bots`; the daemon's version becomes 0.2.0.
- `crates/protocol`: adds `bot.rs` DTOs, `transport::pipe_name`, the `bot.*` requests, and the bot events.
- `crates/app-core`: extends `acp` (see below) and makes `parse_command` public. No behavior change to the commit-message path.
- `apps/rune`: adds `View::Bots`, a `bots` module, and uses `client` for the transport.

`app-core` gains no dependency on `bots`; the graph is `protocol ← client ← cli`, `protocol ← app-core ← bots ← daemon`, and `protocol ← app-core ← goko-rune`. The daemon gains `app-core` transitively (SQLite, `lsp-types`, `url`, `shlex`); that is the cost of reusing the ACP client and the private-store helpers, and it is accepted.

### `bot.db` schema

`GOKO_HOME/bot.db`, mode 0600, WAL (the `-wal` and `-shm` files are set to 0600 on Unix), `foreign_keys = ON`, 5-second busy timeout, `user_version` migrations. Migration 1:

```sql
CREATE TABLE bots (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE COLLATE NOCASE,
    agent_id TEXT NOT NULL,
    agent_label TEXT NOT NULL,
    agent_command TEXT NOT NULL,
    extra_args TEXT NOT NULL DEFAULT '[]',
    permission_mode TEXT NOT NULL CHECK (permission_mode IN ('ask','auto','read-only')),
    paused INTEGER NOT NULL DEFAULT 0,
    home_path TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE bot_chats (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('home','automation','worker')),
    acp_session_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX one_home_chat ON bot_chats(bot_id) WHERE kind = 'home';

CREATE TABLE bot_messages (
    id TEXT PRIMARY KEY,
    chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('user','assistant','system')),
    kind TEXT NOT NULL CHECK (kind IN ('text','thought','tool_call','tool_result','permission','context','error','turn','unknown')),
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (chat_id, seq)
);

CREATE TABLE bot_items (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    done_means TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('planned','in_progress','needs_you','waiting','done','cancelled')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closed_at INTEGER,
    UNIQUE (bot_id, number)
);

CREATE TABLE bot_item_events (
    id TEXT PRIMARY KEY,
    item_id TEXT NOT NULL REFERENCES bot_items(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('comment','status','ask','answer')),
    body TEXT NOT NULL,
    author TEXT NOT NULL CHECK (author IN ('bot','owner')),
    created_at INTEGER NOT NULL
);
```

`bots.chat_id` has no foreign key because the bot and its Home chat are created in one transaction and the chat's `bot_id` already references the bot. Phase 1 writes only `bot_chats.kind = 'home'`, never `bot_items.status = 'waiting'`, and only `bot_item_events.kind` `comment` and `status`; the other values are reserved for Phase 2 so its migration does not rebuild these tables. Message bodies are JSON: `{"text": ...}` for text/thought/context/error, the normalized ACP tool call for `tool_call`/`tool_result`, the permission request and answer state for `permission`, and `{"turn_id": ..., "status": ...}` for `turn`. Each body is capped at 1 MiB. Deleting a bot cascades to chats, messages, items, and item events.

### Protocol

New `protocol::bot` types: `BotInfo`, `BotListEntry`, `BotChatInfo`, `BotMessage`, `BotTurn`, `BotItem`, `BotItemEvent`, `BotPermission`, `BotAgent` (`id`, `label`, `command`), `BotCreate`, `BotUpdate`, and the request/result shapes below.

Requests (all carry the usual `id`):

| Request | Payload | Result |
|---|---|---|
| `bot.list` | `{}` | `{ "bots": [BotListEntry] }` |
| `bot.create` | `{ name, purpose, agent: { id, label, command }, extra_args: [string], permission_mode }` | `BotInfo` |
| `bot.update` | `{ bot_id, name?, purpose?, agent?, extra_args?, permission_mode?, paused? }` | `BotInfo` |
| `bot.delete` | `{ bot_id, delete_home: bool }` | `{}` |
| `bot.chat.open` | `{ bot_id }` | `BotChat` (Home chat and the newest 100 messages) |
| `bot.chat.history` | `{ bot_id, chat_id, before_seq?, limit? }` | `{ "messages": [BotMessage], "has_more": bool }` |
| `bot.chat.send` | `{ bot_id, chat_id, text }` | `{ "turn_id": string }` |
| `bot.chat.cancel` | `{ bot_id, chat_id }` | `{}` |
| `bot.permission.answer` | `{ bot_id, chat_id, request_id, option_id: string? }` | `{}` |
| `bot.item.list` | `{ bot_id, include_closed?: bool }` | `{ "items": [BotItem] }` |
| `bot.item.get` | `{ bot_id, number }` | `{ "item": BotItem, "events": [BotItemEvent] }` |
| `bot.item.add` | `{ bot_id, title, description?, done_means? }` | `BotItem` |
| `bot.item.set` | `{ bot_id, number, status?, comment? }` | `BotItem` |
| `bot.item.comment` | `{ bot_id, number, text }` | `BotItem` |
| `bot.memory.list` | `{ bot_id }` | `{ "text": string }` |
| `bot.memory.forget` | `{ bot_id, fact }` | `{ "removed": string }` |
| `bot.cli.status` | `{}` | `{ "bot": BotInfo, "chat_id": string, "turn_id": string }` |

`BotListEntry` is `{ "bot": BotInfo, "turn": BotTurn?, "needs_you": number, "last_activity_at": number }`. `BotChat` is `{ "chat": BotChatInfo, "messages": [BotMessage], "turn": BotTurn? }`. `BotTurn` is `{ "turn_id": string, "status": "running"|"waiting_permission"|"done"|"cancelled"|"error", "message"?: string, "started_at": number, "ended_at"?: number }`. `BotInfo` is `{ id, name, slug, agent_id, agent_label, extra_args, permission_mode, paused, home_path, chat_id, created_at, updated_at }`. `BotChatInfo` is `{ id, bot_id, title, kind, created_at, updated_at }`. `BotMessage` is `{ id, seq, role, kind, body, created_at }`. `BotItem` is `{ id, number, title, description, done_means, status, created_at, updated_at, closed_at? }`. `BotItemEvent` is `{ id, item_id, kind, body, author, created_at }`. `BotPermission` is `{ request_id, chat_id, tool_call, options: [{ option_id, name, kind }] }`.

New events on the existing `events.subscribe` stream:

| Event | Payload |
|---|---|
| `bot.updated` | `{ "bot": BotInfo }` |
| `bot.chat.message` | `{ "chat_id": string, "message": BotMessage }` |
| `bot.chat.delta` | `{ "chat_id": string, "message_id": string, "text": string }` |
| `bot.chat.turn` | `{ "chat_id": string, "turn": BotTurn }` |
| `bot.permission.request` | `{ "chat_id": string, "request": BotPermission }` |
| `bot.permission.closed` | `{ "chat_id": string, "request_id": string }` |
| `bot.item.updated` | `{ "item": BotItem }` |

A bot caller (`gokoc`) may send only `bot.cli.status`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, and `bot.memory.forget`; `bot_id` is resolved from the capability, and a supplied `bot_id` for another bot is refused. Every other request, including `events.subscribe`, `session.*`, `terminal.*`, `system.shutdown`, and bot administration, is refused with `invalid_argument`.

`events.subscribe` gains an optional `features: [string]` field; `"bots"` opts the connection into the bot events above. A client that sends no features — every older app — receives only session events, so the new `Event` variants never reach an `Event` deserializer that does not know them. An older daemon ignores the field. The app always sends `["bots"]`.

### Capability auth

`BotService::issue_capability(bot_id, chat_id, turn_id)` returns 64 hex characters from 32 random bytes. The registry holds them in memory only, keyed by the token, with the bot, chat, and turn ids and an expiry of turn end plus 60 seconds. The token is passed to the ACP child as `GOKO_BOT_CAPABILITY`, with `GOKO_BOT_ID`, `GOKO_BOT_CHAT_ID`, `GOKO_BOT_TURN_ID`, `GOKO_CLI`, and `GOKO_HOME`.

The daemon's `Hello` accepts either the daemon token (owner) or a live capability (bot). The connection stores `Caller::Owner` or `Caller::Bot(BotCaller)`. A capability is revoked when its turn ends, after the grace; a revoked or expired token fails the handshake. Capability tokens are never written to disk or logged; the daemon does not log `bot.*` payloads. This scopes accidental or misdirected CLI calls; it is not a sandbox against a hostile agent, which runs as the owner and can read `daemon.token`.

### ACP extension

`app-core::acp` gains, additively:

- `Connection::connect_in(spec: &AcpSpec, cwd: &Path) -> Result<Connection, AcpError>` — the process runs in `cwd`; `shutdown` removes only a temp directory the connection created, never a caller-provided `cwd`. The existing `Connection::connect` keeps using a fresh temp dir.
- `Connection::open_session(cwd: &Path) -> Result<SessionHandle, AcpError>` — sends `session/new`, registers update and permission channels, and keeps the session open across prompts.
- `SessionHandle::prompt(text: &str) -> Result<PromptTurn, AcpError>` — sends `session/prompt`; the caller consumes `SessionUpdate` values (text, thought, tool call, tool call update, plan, unknown) and a final result. `SessionHandle::cancel()` sends `session/cancel`. `SessionHandle::respond_permission(request_id, option_id: Option<&str>)` answers a pending request. `SessionHandle::close()` sends `session/close` when advertised. A `session/request_permission` is handed to the session handler and its JSON-RPC response is written when the handler answers, without blocking the reader loop.
- `Capabilities::load_session` from `agentCapabilities.loadSession`; when true, `SessionHandle::load(session_id, cwd)` is used on reconnect.
- `parse_command` becomes `pub`.

The existing `run_session` is reimplemented on `open_session` with a permission handler that always cancels, preserving the commit-message behavior. The fake ACP agent fixture gains cases for permission requests, `session/load`, cancel, and a session that outlives one prompt.

### App state and view

`State` gains `bots: bots::BotsState`: the list, selected bot, Home/Chat tab, per-bot drafts, the open chat's messages, a pending request map, and an error. The daemon client's `UiEvent::Event` already carries `protocol::message::Event`; `sessions::apply_session_event` routes `Event::Bot*` to `BotsState`. `Daemon::supports_bots()` checks `gokod >= 0.2.0`; the app always adds `features: ["bots"]` to `events.subscribe`, and an older daemon ignores it. The Bots view sends `bot.*` through `Daemon::call_json` and drains replies in `poll`, like session requests.

`chrome::view_switch` gains a third segment. `main::view` renders `bots::workspace` for `View::Bots` without the terminal tab strip or session controls. The project sidebar stays. The Bots view's own header has the bot name, Home/Chat segments, and a status chip.

### Packaging and version gate

`gokoc` is built by `cargo build --workspace`. `apps/rune/bundle-macos.sh` copies it into `Contents/MacOS/`; `apps/rune/package-linux.sh` and `apps/rune/package-windows.ps1` copy it into `dist/goko/`; `apps/rune/run-macos.sh` uses the bundle. `distribution/install.sh` and `distribution/install.ps1` validate its presence and keep it beside the app; they do not add it to `PATH` because it only works inside a bot turn. `crates/daemon/Cargo.toml` bumps `gokod` to 0.2.0; `apps/rune/src/daemon.rs::supports_bots` gates the Bots view.

## Verification

- `cargo test -p bots`: store/migrations (0600, WAL, idempotent reopen, cascade), homes (slug, containment, seeds, preamble regeneration), chat (fake ACP: text stream, tool call, permission wait/answer, cancel, queue, idle, restart), capability registry.
- `cargo test -p protocol`: every new request and event round-trips; old frames still parse.
- `cargo test -p app-core acp`: the existing commit-message tests pass; `connect_in` does not remove a caller cwd; permission forwarding, cancel, `session/load`, and process-tree kill are covered with the fake ACP agent.
- `cargo test -p goko-cli`: a fake daemon on the socket exercises the capability hello, the item and memory requests, the plain-text and `--json` output, and the exit codes; the `gokoc` binary is located through `CARGO_BIN_EXE_gokoc`.
- `cargo test -p daemon --test bots_ipc`: a real `gokod` in a temp `GOKO_HOME` with the fake ACP agent creates a bot, streams a turn, answers a permission, adds and comments an item, restarts, and reloads history; a corrupt `bot.db` leaves `system.health` working; the owner token versus a capability, a capability's refusal of `session.create`/`events.subscribe`, a revoked or expired capability, and another bot's id are covered.
- `cargo test -p goko-rune`: scene tests for the Bots segment, list, create/edit/delete, Home items, Chat streaming, permission cards, Stop, load-earlier, and the old-daemon disabled state.
- App check with `agent-desktop` on a fresh copy of `target/Goko.app` (unique bundle name, Goko window only, headless unless the user allows `--headed`, no `screencapture`): create a bot with the fake ACP agent, send a message, see the stream, a permission card, an item, and the CLI result; screenshot or accessibility-tree evidence for each step.
- Packaging check: `apps/rune/bundle-macos.sh target/release target/Goko-bots-check.app` produces a bundle with an executable `Contents/MacOS/gokoc`; inside a bot turn, `gokoc bot status` prints the bot and turn.
- `cargo test --workspace`; the Windows CI subset gains `-p bots` for the platform-neutral store/home/item tests, while the fake-ACP chat tests are Unix-only like the existing ACP tests.
- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`.
- Limit: the automated checks use the fake ACP agent. A real Claude, Codex, OpenCode, Devin, or Gemini account is a manual smoke test; the app check cannot prove a real agent's permission behavior.

## Related context

- [Architecture overview](../../../llm/architecture/overview.md) — process topology and domain boundaries.
- [Gokod daemon](../../../llm/domains/gokod-daemon.md) — transport, auth, PTY and process ownership, shutdown.
- [Rune chrome](../../../llm/domains/rune-chrome.md) — the view switch, sidebar, tabs and input ownership.
- [Rune editor](../../../llm/domains/rune-editor.md) — the existing ACP commit-message path that this change must not alter.
- [Desktop settings](../../../llm/domains/desktop-settings.md) — the ACP agent settings the bot create dialog reads.
