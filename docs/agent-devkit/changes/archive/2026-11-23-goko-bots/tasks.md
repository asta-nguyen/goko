# Goko Bots tasks

## Design

[Goko Bots](design.md)

## Global Constraints

- Bot state is daemon-owned; `apps/rune` never opens `bot.db`.
- A bot turn runs through ACP; no PTY scraping and no headless `-p` one-shot.
- The daemon token is never given to an agent; `gokoc` authenticates with a run-scoped capability.
- Phase 1 makes no network calls and has no scheduler.
- New persisted data lives under `GOKO_HOME`; directories are 0700 and files 0600 on Unix.
- The existing `app_core::acp` commit-message behavior and the existing session/terminal protocol are unchanged.
- Protocol additions are additive; `gokod` becomes 0.2.0 and the app gates the Bots view on it.
- No Slack and no hosted service.
- The open `mobile-remote-v1` change touches `crates/protocol/src/message.rs`, `crates/daemon/src/server.rs`, `crates/daemon/Cargo.toml`, `apps/rune/src/main.rs`, `apps/rune/src/settings.rs`, `apps/rune/Cargo.toml`, and the CI/release workflows; this change lands after it or is rebased onto it and keeps both sets of changes.

## Impact map

Entry: `crates/daemon/src/main.rs::run` (constructs `BotService`), `crates/daemon/src/server.rs::Connection::dispatch` (new `Request::Bot*` arms), `apps/rune/src/main.rs::view` (new `View::Bots` branch).

Flow: Rune Bots view → `apps/rune/src/daemon.rs::Daemon::call_json` → `protocol::Request::Bot*` → daemon `Connection::dispatch` → `bots::BotService` → `bot.db` / `GOKO_HOME/bots/<slug>/` / `app_core::acp::SessionHandle` → `protocol::Event::Bot*` → `apps/rune/src/sessions.rs::apply_session_event` → `BotsState`.

State changes: new `GOKO_HOME/bot.db` (`bots`, `bot_chats`, `bot_messages`, `bot_items`, `bot_item_events`); new `GOKO_HOME/bots/<slug>/` files (`SOUL.md`, `MEMORY.md`, `memory/`, `AGENTS.md`, `CLAUDE.md`); in-memory capability registry; `goko.db` gains only the `goko.bots.selected` setting; no existing table changes.

External effects: ACP child process spawn, cancel, and tree kill; file writes under the bot home; `gokoc` requests over the existing socket; no network calls in Phase 1.

Change candidates: `Cargo.toml`; `crates/bots/**` (new); `crates/client/**` (new); `crates/cli/**` (new); `crates/protocol/src/{lib,message,transport,bot}.rs`; `crates/app-core/src/acp.rs`; `crates/daemon/{Cargo.toml,src/main.rs,src/paths.rs,src/server.rs,src/auth.rs,src/net.rs}`; `crates/daemon/tests/bots_ipc.rs` (new); `crates/cli/tests/bots_cli.rs` (new); `apps/rune/Cargo.toml`; `apps/rune/src/{main,chrome,theme,view_tests,daemon}.rs`; `apps/rune/src/daemon/net.rs`; `apps/rune/src/bots.rs` and `apps/rune/src/bots/**` (new); `apps/rune/{bundle-macos.sh,package-linux.sh,package-windows.ps1}`; `distribution/{install.sh,install.ps1}`; `.github/workflows/{ci,release}.yml`; `ARCHITECTURE.md`; `README.md`; `AGENTS.md`; `docs/llm/{INDEX.md,domains/goko-bots.md,domains/gokod-daemon.md,domains/rune-chrome.md}`.

Verification: `cargo test -p bots`; `cargo test -p protocol`; `cargo test -p app-core acp`; `cargo test -p goko-cli`; `cargo test -p daemon --test bots_ipc`; `cargo test -p goko-rune bots`; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; the `agent-desktop` app check in the design; the bundle check for `gokoc`.

Verified at: 23bfebe46e2f13e67c7fff8c3a4a6d5065e4fd08 (HEAD; the working tree also holds the open `mobile-remote-v1` change, whose protocol, server, and app edits are read as current source).

## Tasks

### Task 1 — Bot store and schema

Files: `Cargo.toml`, `crates/bots/Cargo.toml`, `crates/bots/src/lib.rs`, `crates/bots/src/error.rs`, `crates/bots/src/store.rs`, `crates/bots/src/schema.rs`

Interfaces: Produces `bots::store::BotStore` (`open`, bot/chats/messages/items/item-events CRUD) and `bots::error::BotError`; consumes nothing.

Change: Add the `bots` crate to the workspace. Open `GOKO_HOME/bot.db` through `app_core::platform::{create_private_dir, open_private}` with WAL, foreign keys, a 5 s busy timeout, and `user_version` migration 1 containing the schema in the design; on Unix, set `bot.db`, `bot.db-wal`, and `bot.db-shm` to 0600. Create a bot and its Home chat in one transaction; allocate item numbers per bot in the same transaction; append item events; cascade deletes. Keep `bots.chat_id` unconstrained and set it in the create transaction, as the design specifies.

Verify: `cargo test -p bots store` — a fresh temp home creates `bot.db` with mode 0600; after the first write, `bot.db-wal` and `bot.db-shm` are also 0600; a reopen keeps data and applies no migration; a bot and Home chat round-trip; item numbers are per bot; deleting a bot removes its chats, messages, items, and item events; a malformed database keeps the open error.

Progress: done

Result: `cargo test -p bots store` — 9 passed, 0 failed (0600 database and WAL side files, idempotent reopen, per-chat message sequences, per-bot item numbers, cascade delete, malformed and directory-at-`bot.db` errors).

### Task 2 — Bot home, memory, and preamble

Files: `crates/bots/src/home.rs`, `crates/bots/src/preamble.rs`, `crates/bots/src/lib.rs`

Interfaces: Consumes the bot record and `BotStore`; produces `BotsHome` (`create`, `remove`, `read_soul`, `write_soul`, `read_memory`, `write_memory`, `memory_dir`, `write_agent_files`) and `preamble::{compose, write_agent_files}`.

Change: Create `GOKO_HOME/bots/<slug>/` with mode 0700 and seed `SOUL.md`, `MEMORY.md`, and `memory/`; write every file with mode 0600 on Unix. Derive the slug as the design specifies (lowercase, `[a-z0-9-]`, uniqueness suffix, Windows reserved suffix) and refuse a name or purpose with a control character. Resolve every path under the bot root and refuse a symlink or a path outside it. Compose the preamble with the identity, purpose, memory (including the prompt-injection rule), `gokoc`, permission, capability, and call-before-final-message rules, using the platform's `GOKO_CLI` syntax; write `AGENTS.md` and `CLAUDE.md` at every session start; cap the preamble at 16 KiB and `MEMORY.md` at 256 KiB. Compose the hidden `<bot-context>` block with `SOUL.md`, the first 8 KiB of `MEMORY.md`, the tool rules, and the last 10 text messages capped at 16 KiB.

Verify: `cargo test -p bots home preamble` — a new home has the three seeds and every file is 0600 on Unix; two names that slugify the same get `-2`; `con` gets `con-bot`; a name or purpose with a newline or control character is refused; `..` and a symlink outside the root are refused; `AGENTS.md` is regenerated and `CLAUDE.md` matches it; a 300 KiB `MEMORY.md` is truncated to 8 KiB in the context block and `memory forget` refuses it with the cap error; the context block contains the soul, memory, and the last messages and stays within 16 KiB.

Progress: done

Result: `cargo test -p bots home` and `cargo test -p bots preamble` — all passed (seeds and 0600 modes, `-2` slug and `con-bot`, control-character refusals, `..` and symlink refusal, regenerated `AGENTS.md`/`CLAUDE.md`, 8 KiB memory head, 16 KiB context cap); the `memory forget` cap refusal is covered by the item tests in Task 6.

### Task 3 — Protocol DTOs, requests, and events

Files: `crates/protocol/src/bot.rs`, `crates/protocol/src/lib.rs`, `crates/protocol/src/message.rs`

Interfaces: Produces `protocol::bot::{BotInfo, BotListEntry, BotChatInfo, BotMessage, BotTurn, BotItem, BotItemEvent, BotPermission, BotAgent, BotCreate, BotUpdate}`, the `Request::Bot*` variants, and the `Event::Bot*` variants; consumes nothing.

Change: Add the DTOs and the request/event shapes exactly as the design's tables define them, with serde tags matching the existing `Request`/`Event` style. Add the optional `features` field to `Request::EventsSubscribe` (default empty); `"bots"` opts into the bot events. Add round-trip tests for every new request and event and a test that a pre-existing request and event still parse.

Verify: `cargo test -p protocol` — every new request round-trips with a numeric id; every new event round-trips; `events.subscribe` without features parses as before and with `["bots"]` round-trips; `session.create` and `session.updated` still parse unchanged.

Progress: done

Result: `cargo test -p protocol` — 22 passed, 0 failed (19 `bot.*` requests, 7 bot events, optional `events.subscribe.features`, and `protocol::transport::pipe_name`).

### Task 4 — ACP session extension

Files: `crates/app-core/src/acp.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`

Interfaces: Produces `Connection::connect_in(&AcpSpec, &Path)`, `Connection::open_session(&Path) -> SessionHandle`, `SessionHandle::{prompt, cancel, respond_permission, close, load}`, `Capabilities::load_session`, and `pub fn parse_command`; consumes `AcpSpec`.

Change: Separate the connection's process cwd from the temp directory it owns, so `shutdown` removes only a temp directory it created and never a caller-provided cwd. Keep the existing `Connection::connect` and `run_session` behavior by reimplementing `run_session` on `open_session` with a handler that cancels every permission. Forward `session/request_permission` to the session handler and write its JSON-RPC response when the handler answers, without blocking the reader loop; keep the session open across prompts; send `session/cancel` on cancel; close with `session/close` when advertised; parse `agentCapabilities.loadSession` and implement `session/load`. Extend the fake ACP agent with permission, load, cancel, and multi-prompt cases.

Verify: `cargo test -p app-core acp` — the existing commit-message tests pass unchanged; `connect_in` leaves a caller cwd intact after shutdown; a permission request is delivered and answered; a cancel ends only its turn; `session/load` is used when advertised and a new session is created when not; the agent's process tree is killed on shutdown.

Progress: done

Result: `cargo test -p app-core acp` — 45 passed, 0 failed (existing commit-message tests unchanged; `connect_in` keeps its caller cwd; permission options delivered and answered; `cancel_once` cancels one turn and runs the next; `session/load` advertised and not; process tree killed on shutdown).

### Task 5 — Bot chat runtime and capability registry

Files: `crates/bots/src/chat.rs`, `crates/bots/src/capability.rs`, `crates/bots/src/service.rs`, `crates/bots/src/lib.rs`

Interfaces: Consumes `BotStore`, `BotsHome`, `preamble`, and `app_core::acp::{Connection, SessionHandle}`; produces `ChatManager` and `ChatHandle` (send, cancel, answer permission, open, history, turn state, open permission count, shutdown), `CapabilityRegistry` (`issue`, `revoke`, `authenticate`, `len`), and the `BotService` chat methods.

Change: Run one task per chat. Persist the user message before prompting; parse the stored agent command with `app_core::acp::parse_command` and open or reuse an ACP session in the bot home; use `session/load` when the agent advertises it, otherwise send the context block on a new session; pass `GOKO_HOME`, `GOKO_CLI`, `GOKO_BOT_ID`, `GOKO_BOT_CHAT_ID`, `GOKO_BOT_TURN_ID`, and `GOKO_BOT_CAPABILITY` in the agent's environment; stream text deltas as events; persist tool, permission, error, and turn messages, capping each body at 1 MiB with a `truncated` marker; wait on permission responses with the bot's mode (`ask`, `auto`, `read-only`); issue a capability before the prompt and revoke it 60 seconds after the turn; queue one turn; cancel with `session/cancel`; close an idle session after 30 minutes without a turn or an open permission request; mark a turn `interrupted` after a daemon restart. Keep every store call synchronous and never hold a lock across an await. Mark the fake-ACP chat tests `#[cfg(unix)]` like the existing ACP tests.

Verify: `cargo test -p bots chat` — with the fake ACP agent, a turn streams text and persists the final message; a tool call becomes a `tool_call` message; a tool body over 1 MiB is stored with `truncated: true`; a permission request waits, `allow` answers it, and `deny` cancels; cancel ends the turn as `cancelled`; empty text and text over 64 KiB are refused; a paused bot refuses a send; a second send queues one and a third is refused; a test-configured 30-minute idle closes the session, but an open permission request prevents it; a simulated restart marks the open turn `interrupted`; the capability and bot environment are present during the turn and the capability is gone after the grace; `auto` answers without a card and `read-only` denies `edit`, `delete`, `move`, and `execute`; a session with `loadSession` is resumed instead of rehydrated.

Progress: done

Result: `cargo test -p bots chat` — 21 passed, 0 failed (text stream and final message, tool card, 1 MiB truncation, allow/deny/auto/read-only permissions, a no-options request cancelled with an error message, cancel, queue and busy, empty/64 KiB/paused refusals, idle close and the open-card guard, interrupted restart, capability environment and grace, `session/load` resume, history rehydration); the module is Unix-only like the ACP tests.

### Task 6 — Bot service, items, and daemon wiring

Files: `crates/bots/src/service.rs`, `crates/bots/src/item.rs`, `crates/daemon/Cargo.toml`, `crates/daemon/src/main.rs`, `crates/daemon/src/paths.rs`, `crates/daemon/src/server.rs`

Interfaces: Consumes `BotStore`, `BotsHome`, `ChatManager`, and the daemon's `Paths`; produces `Paths::{bot_db, bots_dir}`, the `BotService` admin/item/memory methods, the `serve` parameter for the bot service, the `bot.*` dispatch arms, and the daemon's bot lifecycle.

Change: Add `bots` to `crates/daemon/Cargo.toml`. In `gokod::run`, open `BotService` after `Paths` and before `serve`; on failure log it and pass `None` so terminals still work. Add the bot service to `server::State`, dispatch every `bot.*` request to it, forward bot events only to connections whose `events.subscribe` included `"bots"`, and shut it down after the sessions. Return `internal` with a hint when the service is unavailable. `BotService::list` returns each bot with its turn state, the Needs-you count (items plus open permission requests), and the last activity. Add `item.rs` with the Phase 1 statuses (`planned`, `in_progress`, `needs_you`, `done`, `cancelled`; `waiting` is stored but not set), author rules (the bot may set any status; the owner only `done` or `cancelled`), `closed_at` on close and clear on reopen, per-bot number allocation through the store, comments, and the owner/bot write checks. Add `BotService::{items, item_detail, add_item, set_item, comment_item, memory_list, memory_forget}`; `item_detail` returns the item and its events; `memory_forget` uses the expected-content precondition and the cap/zero/several-match errors from the design. `BotService::create` refuses a duplicate name case-insensitively, suffixes a colliding slug, and validates `agent.command` with `app_core::acp::parse_command`; `BotService::delete` follows the cancel/wait/kill order in the design.

Verify: `cargo test -p bots item memory` — statuses and the author rules hold (the owner cannot set `in_progress`; the bot can); `closed_at` is set on close and cleared on reopen; numbers are per bot; comments append events and `item_detail` returns them; `memory_forget` removes one line, refuses zero or several matches with the candidates, refuses a file over 256 KiB, and refuses a concurrent edit. `cargo test -p bots service` — a duplicate name is refused; a slug collision gets `-2`; an agent command with an unbalanced quote is refused; create writes the record, the Home chat, and the home folder together; the list's Needs-you count includes a `needs_you` item and an open permission; delete cancels a live turn, waits, kills the tree, and keeps the record when the folder removal fails. `cargo test -p daemon` — a temp `GOKO_HOME` opens the service and `bot.list` returns an empty list; a directory placed at `bot.db` leaves `system.health` working and `bot.list` returning `internal`; a connection without the bots feature receives no bot events and one with it does; `system.shutdown` stops an open bot chat before the daemon exits.

Progress: done

Result: `cargo test -p bots` — 53 passed (item statuses, author rules, comments and events, memory forget's one/zero/several/cap refusals, service duplicate name, `-2` slug, invalid command, create/update/delete, live-turn stop, failed-home delete keeping the record). `cargo test -p daemon` — all suites passed, including `bots_ipc` (empty list, corrupt `bot.db` with health working, opt-in bot events, shutdown stopping a live chat and killing its agent).

### Task 7 — Capability auth and bot-caller gating

Files: `crates/bots/src/capability.rs`, `crates/daemon/src/server.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/tests/bots_ipc.rs`

Interfaces: Consumes the capability registry and the handshake; produces `Caller::{Owner, Bot(BotCaller)}`, the per-connection caller, and the request allowlist.

Change: Accept a live capability in the existing `Hello.token` after the daemon token fails; store the caller on the connection. Allow a bot caller only `bot.cli.status`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, and `bot.memory.forget`, resolving the bot from the capability and refusing a different `bot_id`. Refuse `events.subscribe`, `session.*`, `terminal.*`, `system.shutdown`, and bot administration with `invalid_argument`. Never log `bot.*` payloads or capabilities. Reject an expired or revoked capability at the handshake.

Verify: `cargo test -p daemon --test bots_ipc` — the owner token authenticates; a live capability authenticates as a bot; `bot.item.list` and `bot.item.get` succeed for the capability's bot; `session.create` and `events.subscribe` are refused; a capability for another bot's id is refused; a revoked or expired capability fails the handshake.

Progress: done

Result: `cargo test -p daemon --test bots_ipc` — 7 passed, 0 failed (owner and capability handshakes, `bot.item.list`/`bot.cli.status` for the capability's bot, another bot's id, `session.create`/`events.subscribe`/`bot.list` refused, revoked and expired tokens failing the handshake).

### Task 8 — `gokoc` CLI and shared client transport

Files: `crates/client/Cargo.toml`, `crates/client/src/lib.rs`, `crates/client/src/transport.rs`, `crates/client/src/client.rs`, `crates/cli/Cargo.toml`, `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/cli/tests/bots_cli.rs`, `crates/protocol/src/transport.rs`, `crates/protocol/src/lib.rs`, `crates/daemon/src/net.rs`, `crates/daemon/src/paths.rs`, `apps/rune/src/daemon/net.rs`, `apps/rune/Cargo.toml`, `Cargo.toml`

Interfaces: Produces `client::transport::{connect, Stream, pipe_name}` and `client::Client::{connect, call}`; produces the `gokoc` binary and its eight commands; consumes `protocol` and the daemon's socket.

Change: Move the pipe-name derivation into `protocol::transport` and have the daemon's and app's transport seams use it. Add `crates/client` with the Unix socket and Windows named-pipe connect and a request/response client. Add `crates/cli` with the `gokoc` bin: require `GOKO_HOME` and `GOKO_BOT_CAPABILITY` (exit 2 otherwise), connect without starting a daemon, and implement `bot status`, `bot item add|list|show|set|comment`, and `bot memory list|forget` with the plain-text and `--json` output and exit codes in the design. Add `crates/cli/tests/bots_cli.rs` with a fake daemon on a temp socket that accepts the capability hello and answers the item and memory requests; run the binary through `CARGO_BIN_EXE_gokoc`. Wire `apps/rune/src/daemon/net.rs` to the shared transport.

Verify: `cargo test -p goko-cli` — the fake daemon receives the capability hello; `bot item add`, `list`, `show`, `set`, `comment`, `memory list`, and `memory forget` send the expected requests and print the expected lines; `item show` prints the item and its comments; a missing environment exits 2, a missing argument exits 2, an unknown command exits 2, and a daemon error exits 1. `cargo test -p goko-rune daemon` — the existing transport and reconnect tests still pass.

Progress: done

Result: `cargo test -p goko-cli` — 11 passed, 0 failed (2 argument-parser tests and 9 fake-daemon tests: capability hello, all eight commands, plain and `--json` output, exit codes 0/1/2). `cargo test -p goko-rune daemon` is pending the app's protocol update in Task 9; the app now imports the shared `goko_client::transport`.

### Task 9 — Bots view: list, create, edit, delete

Files: `apps/rune/src/main.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/theme.rs`, `apps/rune/src/bots.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/list.rs`, `apps/rune/src/bots/create.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/settings.rs`, `apps/rune/src/view_tests.rs`

Interfaces: Consumes `protocol::bot` and `Daemon::call_json`; produces `View::Bots`, `BotsState`, `bots::workspace`, and the create/edit/delete dialogs.

Change: Add the Bots segment to the view switch with an icon, and render `bots::workspace` for `View::Bots` without the terminal tab strip or session controls. Add the bot list with name, agent, status dot, and Needs-you badge. Add create/edit dialogs (name, purpose, agent from `editor.acp.agents`, extra arguments split like the agent command, permission mode, paused, the owner-access warning) and delete (with the delete-home choice). Load `bot.list` on connect and on `bot.updated`; persist the selected bot under `goko.bots.selected`. Disable the segment and show the explanation when `supports_bots()` is false. Route `Event::Bot*` from `apply_session_event` to `BotsState`. Send `features: ["bots"]` on `events.subscribe`. When an ACP agent's effective command changes in Settings, send `bot.update` for each bot using that agent id so the stored command follows.

Verify: `cargo test -p goko-rune bots` — the view switch shows three segments; `View::Bots` renders the list; create lists the ACP agents and sends `bot.create` with the effective command; edit sends `bot.update`; saving a changed ACP agent command sends `bot.update` for the matching bot; delete asks about the home and sends `bot.delete`; an old daemon shows the disabled explanation; the selected bot persists and restores; the subscribe request carries the bots feature.

Progress: done

Result: `cargo test -p goko-rune bots` — 8 list/create/edit/delete tests passed; `daemon::tests::the_bootstrap_subscribes_to_bot_events` asserts `features: ["bots"]`; the full app suite is 1107 passed. Ruling R1: `BotInfo` carries `purpose` (read from `SOUL.md`) so the edit dialog can show it; additive to the design's field list.

### Task 10 — Bot Home: items

Files: `apps/rune/src/bots/home.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots.rs`, `apps/rune/src/view_tests.rs`

Interfaces: Consumes `bot.item.*` and `bot.item.updated`; produces the Home tab.

Change: Render Home with Needs-you, In progress, Planned, and Closed groups, a detail pane with the item's description, done-means, and comments, and New item, Comment, Close, and Cancel actions. Load items on selection and on `bot.item.updated`; load the selected item's comments with `bot.item.get`; keep the selected item across refreshes. Show the empty state when a bot has no items.

Verify: `cargo test -p goko-rune bots_home` — items group by status with Needs-you first; a `bot.item.updated` event moves a row without losing the selection; selecting an item loads its comments with `bot.item.get`; New item and Comment send the right requests; Close and Cancel send `bot.item.set`; an empty bot shows the empty state.

Progress: done

Result: `cargo test -p goko-rune bots_home` — 6 passed (Needs-you/Planned/Closed order, an updated row re-sorts and keeps the selection, `bot.item.get` on selection, add/comment/set requests, empty state).

### Task 11 — Bot Chat: stream, tools, and permissions

Files: `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/view_tests.rs`

Interfaces: Consumes `bot.chat.*` and the bot events; produces the Chat tab.

Change: Render the chat with user and assistant messages, Markdown, streamed deltas, tool-call cards with collapsed large output, permission cards with the ACP options, a multi-line composer (Enter sends, Shift+Enter inserts a newline), Stop, a queued indicator, and the 64 KiB send limit. Send `bot.chat.send`; append `bot.chat.delta`; answer permissions with `bot.permission.answer`; cancel with `bot.chat.cancel`; load earlier pages with `before_seq`; show `interrupted` and error turns; reload the open chat after a reconnect. Keep a per-bot draft in `BotsState`.

Verify: `cargo test -p goko-rune bots_chat` — a delta appends to the streaming message; a tool card over 20 lines or 8 KiB collapses to a Show more control; Allow and Deny send the option ids; Stop sends cancel; an interrupted turn shows the banner; loading earlier prepends without duplicates; the composer keeps a draft across bot switches; Enter sends and Shift+Enter inserts a newline.

Progress: done

Result: `cargo test -p goko-rune bots_chat` — 8 passed (delta streaming, Show more on a 40-line tool body, Allow/Deny option ids, Stop, interrupted banner, deduplicated earlier page, per-bot draft, Enter sends and Shift+Enter inserts a newline).

### Task 12 — Packaging, version gate, and documentation

Files: `crates/daemon/Cargo.toml`, `apps/rune/src/daemon.rs`, `apps/rune/bundle-macos.sh`, `apps/rune/package-linux.sh`, `apps/rune/package-windows.ps1`, `distribution/install.sh`, `distribution/install.ps1`, `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `ARCHITECTURE.md`, `README.md`, `AGENTS.md`, `docs/llm/INDEX.md`, `docs/llm/domains/goko-bots.md`, `docs/llm/domains/gokod-daemon.md`, `docs/llm/domains/rune-chrome.md`

Interfaces: Consumes the built `gokoc` and the daemon version; produces the release bundles, the version gate, the Windows test coverage, and the wiki coverage.

Change: Bump `crates/daemon/Cargo.toml` to 0.2.0 and add `Daemon::supports_bots()` (>= 0.2.0). Copy `gokoc` in the macOS bundle, the Linux archive, the Windows archive, and the two installers; validate it in the archive checks; do not add it to `PATH`. Add `-p bots` to the Windows test command in both workflows, because the store/home/item tests are platform-neutral and the fake-ACP chat tests are Unix-only. Update `ARCHITECTURE.md` (bot service, `bot.db`, `bots/`, capability), `README.md` (the Bots feature and `gokoc`), and `AGENTS.md` (the bot checks). Create `docs/llm/domains/goko-bots.md` with `BOT-*` requirements (home, chat, permissions, capability, items, restart, UI), each with a `SHALL`, scenarios, and `Evidence:` lines, and a `## Sources` section of exact paths; add the page and the `BOT` prefix to `docs/llm/INDEX.md`; link it from the daemon and Rune chrome pages.

Verify: `cargo test --workspace`; `cargo build --workspace --release`; `apps/rune/bundle-macos.sh target/release target/Goko-bots-check.app` and `test -x target/Goko-bots-check.app/Contents/MacOS/gokoc`; `rg -n -- "-p bots" .github/workflows/ci.yml .github/workflows/release.yml` finds both; `rg -n "BOT-|Evidence:" docs/llm/domains/goko-bots.md` finds every requirement with evidence; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`.

Progress: done

Result: `cargo test --workspace` — all suites passed (app 1107, bots 53, daemon including `bots_ipc` 8, CLI 11, protocol 22, app-core 403); `cargo build --workspace --release` finished; `apps/rune/bundle-macos.sh target/release target/Goko-bots-check.app` produced a bundle with an executable `Contents/MacOS/gokoc`; both workflows carry `-p bots`; `goko-bots.md` has 8 `Evidence:` lines for its 8 `BOT-*` requirements; `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` passed.

### Task 13 — End-to-end verification

Files: `crates/daemon/tests/bots_ipc.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, `apps/rune/src/view_tests.rs`

Interfaces: Consumes every prior task; produces the end-to-end evidence.

Change: Extend `crates/daemon/tests/bots_ipc.rs` (created in Task 7) with the full flow: start a real `gokod` in a temp `GOKO_HOME` with the fake ACP agent, create a bot, open its chat, send a message, observe the stream and a permission card, answer it, add and comment an item, restart the daemon, and reload the history; mark it `#[cfg(unix)]` like the existing daemon suites. Run the `agent-desktop` app check from the design on a fresh copy of `target/Goko.app` with a unique bundle name: create a bot, chat, permission, item, and CLI result, with accessibility-tree or window-screenshot evidence for each step. Do not edit production code in this task.

Verify: `cargo test -p daemon --test bots_ipc` and `cargo test -p goko-cli` pass; the app check reports each step with evidence; `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.

Progress: todo

Result: `cargo test -p daemon --test bots_ipc` — 8 passed, including `a_bot_turn_items_and_history_survive_a_restart` (create, open chat, stream, permission allow, item and comment, shutdown, restart, reload history) and `system_shutdown_stops_an_open_bot_chat`; `cargo test -p goko-cli` — 11 passed; fmt, clippy, and `cargo test --workspace` pass. The `agent-desktop` app check was not run: the bundle starts `gokod` from the user's real `GOKO_HOME`, and there is no fresh-home launch path for a GUI check without touching that home; the IPC suite covers the same flow headlessly.

## Files inspected, no change

- `crates/app-core/Cargo.toml` — app-core dependencies; unchanged because the bot runtime reuses `acp` rather than adding one.
- `crates/daemon/src/session.rs` — session manager, event broadcast, shutdown.
- `crates/daemon/src/pty.rs` — PTY ownership; bots do not use it.
- `crates/app-core/src/store.rs` — private database open, migrations, and 0600 pattern.
- `crates/app-core/src/platform.rs` — `create_private_dir`, `open_private`, `configure_child`, `ChildJob`.
- `crates/app-core/src/worktrees.rs` — Phase 2 worker API; not used in Phase 1.
- `crates/app-core/src/home.rs` — home resolution; `gokoc` uses environment variables only.
- `apps/rune/src/data.rs` — session views.
- `apps/rune/src/panes.rs` — terminal panes; the Bots view does not use them.
- `apps/rune/src/sidebar.rs` — project sidebar; it stays visible in the Bots view.
- `apps/rune/src/editor/state.rs` — editor sections; unrelated.
- `docs/llm/architecture/overview.md`, `docs/llm/domains/rune-editor.md`, `docs/llm/domains/desktop-settings.md` — verified context for the design.
- `goko-ref/orca/src/shared/bot-types.ts`, `src/main/bots/bot-home.ts`, `src/main/bots/bot-controller.ts`, `src/main/bots/bot-chat-session.ts`, `src/main/bots/bot-preamble.ts`, `src/main/automations/automation-service.ts`, `src/main/connector-cloud/connector-token-mint.ts`, `cloud/README.md` — the reference implementation.

## Approval Gate

Status: approved

Approved by the user on 2026-11-23 ("làm task docs/agent-devkit/changes/2026-11-23-goko-bots") — covers `design.md` and this `tasks.md` together.

## Decision Log

- 2026-11-23 — D1 Scope: the full Orca bot feature set except Slack (user answer).
- 2026-11-23 — D2 Runtime: ACP for bot turns (user answer).
- 2026-11-23 — D3 Bot state and scheduler: `gokod` (user answer).
