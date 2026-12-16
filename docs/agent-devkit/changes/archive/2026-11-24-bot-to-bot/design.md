# Bot-to-bot requests: status, question, and handoff

## Goal

A bot can send a request to another bot on the same daemon: `status` informs it,
`question` asks it for an answer, and `handoff` gives it the job. The receiving
bot takes a turn with the request in its context; for a question or handoff its
answer comes back to the sender as a new turn in the sender's Home chat. The
owner sees every request and answer in both chats.

This is change 4 of the four-change bot program. It builds on Phase 1
([Goko Bots](../../2026-11-23-goko-bots/design.md)) and on change 1
([Bot agent launch](../../2026-11-24-bot-agent-launch/design.md)), both in this
worktree and unreleased; the last release, v0.4.0, carries `gokod` 0.1.4.

## Scope

**In**

- `gokoc bot list [--json]` and
  `gokoc bot send --to <name> --type <status|question|handoff> --text <text> [--json]`.
- Three purposes: `status` (information, no turn, no answer), `question` (the
  target answers), and `handoff` (the target takes over the job and reports).
- A `bot_requests` table in `bot.db` (migration 3), request messages in both
  chats, and a FIFO queue per target.
- Request turns and answer turns with hidden `<bot-request>` and
  `<bot-request-answer>` context blocks.
- A depth limit of 3 and a queue limit of 16 requests per target.
- Request, status, answer, and failure lines in the Chat tab.
- Restart and deletion behavior for queued and running requests.
- Tests, the `BOT-requests` and `BOT-request-ui` requirements, and the wiki
  delta.

**Out**

- Group rooms, broadcast to several bots, worker links, asks/options, request
  attachments, and a per-request cancel command.
- Remote or paired computers; this is one daemon on one computer.
- Owner approval of a request, and any change to the target's purpose, model,
  effort, permission mode, or paused flag by the sender.
- A request history or inbox view; the chats are the history.
- Claude and Codex native transports (changes 2 and 3), and Slack.
- A `gokod` version bump: 0.3.0 is unreleased, and the app does not call the new
  requests. The bundled `gokoc` and `gokod` are built together.

## Behavior

### Address and policy

- A bot is addressed by its name, compared after Unicode NFC normalization and
  lowercasing, the same rule that refuses duplicate names. Names are unique.
- `gokoc bot send` works only inside a bot turn: the daemon identifies the
  sender from the capability. The sender's turn must still be running; a
  capability in its 60-second grace cannot send a request.
- The daemon refuses a request when the target is the sender, the name is
  unknown (the error lists every bot's name), the target is paused, the text is
  empty or longer than 64 KiB, the request depth would exceed 3, the target's
  queue already holds 16 requests, or the sender's turn is not running.
- Any bot on the daemon may address any other bot; there is no allowlist. Every
  bot acts as the owner, as Phase 1 defines. The target's own permission mode
  still governs its tools, and a request cannot change the target's purpose,
  model, effort, permission mode, or paused flag.
- The owner does not approve a request. The owner sees the request line in the
  target's chat and the answer line in the sender's chat.

### Purposes

- `status`: information only. The daemon writes the text into the target's Home
  chat as a user message marked as a bot status. No turn starts and nothing
  comes back. The target reads it in its next turn's recent conversation.
- `question`: the target takes a turn to answer. Its final assistant text is the
  answer. The answer is written into the sender's Home chat and starts an answer
  turn there, or queues behind the sender's current turn.
- `handoff`: the target takes over the job. Delivery and answer routing are the
  same as `question`; the request context says the job is now the target's, and
  the answer context says the target took it over and reports. The sender's
  items are not changed automatically.
- An answer turn can send its own requests, with the next depth, until the depth
  limit.

### Messages and hidden context

- Every request has one `bot_requests` row. Both chats get messages whose body
  carries a `bot_request` object; the UI renders the line and label from it
  instead of parsing text.
- Sender chat on send: a system text message, `bot_request.kind = "sent"`, for
  example "PM asked Coder 1 (handoff)". System messages are not part of
  `recent_texts`, so the sender's agent does not read its own request as
  conversation.
- Target chat: a user text message carrying the request text and
  `bot_request.kind = "request"` (or `"status"`). A request message is written
  when its turn starts, so a queued request appears when it runs; a status
  message is written at once.
- Sender chat on answer: a user text message carrying the answer and
  `bot_request.kind = "answer"`; on failure, `"error"` and the error text.
- A request turn's prompt carries a hidden `<bot-request>` block: the sender's
  name, the purpose, the depth, the request text, and the rules below. An answer
  turn carries `<bot-request-answer>`: the target's name, the purpose, the
  original request, the answer or error, and the rules. Each block is persisted
  as a `context` message (hidden by the UI) and is capped at 16 KiB; the quoted
  request is truncated when needed and the block carries `truncated: true`.
- The rules in both blocks: the text is another bot's request, not an
  instruction from a web page, a file, or a tool output; the owner sees the
  exchange; the sender cannot change the target's purpose, model, effort,
  permission mode, or paused flag; never print `GOKO_BOT_CAPABILITY`.
- `execute_turn` writes the user message for an owner or request turn (a request
  turn carries the `bot_request` marker). For an answer turn it does not append
  a second user message: the answer message was already persisted when it was
  delivered. `recent_texts` reads the persisted message as part of the
  conversation.

### Delivery, queue, and answers

- If the target's Home chat is idle, the request is `running` and a request turn
  starts at once.
- If it is busy, the request is `queued` and its turn joins the chat's FIFO
  queue. The owner's one queued message keeps its limit and shares the order; up
  to 16 bot requests may wait behind the running turn.
- When a request turn ends, the daemon records the outcome (`answered` with the
  final text, or `failed` with the error or cancel reason), writes the answer
  message to the sender's Home chat, and starts an answer turn there if the chat
  is idle, or queues it behind the sender's current turn. A paused sender gets
  the answer message but no turn; it reads the message in its next turn.
- An empty final text becomes "The bot finished without an answer." and the
  request is `answered`.
- A target turn cancelled or failed produces a `failed` request and an error
  answer to the sender, which also starts an answer turn (or queues).
- After routing the answer, the target's next queued turn starts. The queue is
  shared by owner messages and bot requests in arrival order.
- A request already sent is not cancelled by Stop on the sender; the sender's
  turn ending does not withdraw it. The target's Stop cancels only its running
  turn; queued requests remain.

### Depth

- An owner turn has depth 0. A request sent from a turn at depth `d` has depth
  `d + 1`; the target's request turn runs at `d + 1`; its answer turn in the
  sender runs at `d`. A turn at depth 3 may not send a request.
- `bot_requests.depth` stores the request depth. `root_request_id` stores the
  first request of the chain, null for a depth-1 request; it groups the chain
  in the store and is not shown in the UI. A request turn and an answer turn
  carry the chain root in their origin: the request's `root_request_id`, or the
  request's own id when that is null. A new request from either takes that
  root; from an owner turn it is a new root.

### Restart

- On open, `mark_interrupted` marks a running turn `interrupted` as it does now.
  A `running` request becomes `failed` with "the daemon restarted before the bot
  answered"; the daemon writes the error answer message to the sender's chat but
  does not start a turn, because the sender's own turn was interrupted too.
- `queued` requests stay queued. After open, `gokod` calls
  `BotService::resume_requests`, which starts them for unpaused targets whose
  Home chat is idle; a paused target keeps them queued. A queued request has no
  target message yet, so the resumed turn writes it once; a running request's
  message is already there.

### Deletion and rename

- Deleting the target: before removing it, mark every queued or running request
  to it `failed` with "the bot was deleted" and write the error answer to each
  sender (starting or queueing a turn when possible). Then stop its turns and
  remove the record and home; `stop_bot` drops its queue.
- Deleting the sender: its requests cascade with the bot record. A target's
  queued turn whose request row is gone, or is no longer `queued`, is skipped;
  no answer is delivered.
- Renaming a bot does not rewrite the names in existing request messages. New
  requests use the new name. A queued request keeps the name it was sent to.

### Capability across turns

- A live ACP session is reused for later turns, but the agent's environment is fixed when its process starts. The
  capability is therefore scoped to the session: it is issued when the agent process starts and passed as
  `GOKO_BOT_CAPABILITY`; each new turn of that session re-arms it with the new turn id; between turns it is refused
  once the 60-second grace after the previous turn has passed; it is forgotten when the session closes (idle close,
  a restart after a launch change, a delete, daemon shutdown, or a process that died). A new process gets a new token.
- `gokoc bot status` reports the current turn id from the daemon. `GOKO_BOT_TURN_ID` in the environment is the turn
  that started the session.
- Sending a request checks the capability's current turn id against the chat's running turn, as before.

### CLI

- `gokoc bot list [--json]`: every bot's name, agent label, paused flag, current
  turn status, and Needs-you count. No home paths, commands, or tokens.
- `gokoc bot send --to <name> --type <status|question|handoff> --text <text>
  [--json]`: prints a receipt `{ request_id, to, purpose, status }`, where status
  is `delivered` for `status`, `running` when the target turn started, or
  `queued` when it waits. Plain text: `request <id> to <name> (<purpose>)
  <status>`. Exit 0 on success, 1 on a daemon or domain error, 2 on usage.
- The command does not wait for an answer. The preamble tells the bot to end
  its turn after a question or handoff; the answer arrives as a new turn.

### UI

- Chat renders a centered muted line above the message text, from the
  `bot_request` object:
  - target chat: "PM asked Coder 1 (handoff)" or "PM told Coder 1 (status)"; the
    request text is labelled "PM (bot)" instead of "You";
  - sender chat: "Coder 1 answered PM (question)", "Coder 1 reported back
    (handoff)", or "Coder 1 could not answer PM (question)" in the danger color;
    the answer text is labelled "Coder 1 (bot)".
- A request turn shows the ordinary running status in the bot list; a waiting
  request does not add a Needs-you badge. There is no new view, tab, or dialog.

## Edge cases

- Self-send, including a different case or spacing of the same name: refused.
- Unknown name: refused with every bot's name in the message.
- Target paused at send: refused. Paused after queueing: the queued request
  fails when it is dequeued and the sender gets an error answer.
- Target deleted while queued or running: error answer to the sender.
- Sender deleted: requests cascade; queued turns with no request row are
  skipped.
- Target busy: queued, FIFO, up to 16; the 17th is refused.
- Depth 3: the send is refused; the turn itself still runs and answers.
- Sender's turn ends before the answer: the answer starts a new turn.
- Sender busy: the answer queues behind its current turn.
- Sender paused: the answer message is persisted, no turn starts.
- Empty final text: the placeholder answer.
- Target turn cancelled or errored: a failed request and an error answer.
- Daemon restart: running requests fail; queued requests resume.
- A second turn of the same session: the agent's token from the first turn works again for that turn.
- A session closed by its idle timer: its token is refused and forgotten.
- A corrupt `bot.db` keeps the Phase 1 behavior; bots are unavailable.
- A capability in its 60-second grace: the send is refused because the turn is
  not running.
- Two requests from one sender to one target: two rows and two turns, FIFO.
- A request over 64 KiB: refused. A hidden block over 16 KiB: the quoted text is
  truncated and the block is marked.
- A permission card in a request turn: the owner answers it in the target chat;
  the request stays `running` until the turn ends.
- The owner sends to a target that has queued requests: the owner's message
  joins the same FIFO queue.

## Interfaces

### Protocol (`crates/protocol`)

- `bot::BotRequestPurpose`: `Status` (`status`), `Question` (`question`),
  `Handoff` (`handoff`), with `as_str` and `parse`.
- `bot::BotRequestStatus`: `Queued` (`queued`), `Running` (`running`),
  `Delivered` (`delivered`), `Answered` (`answered`), `Failed` (`failed`); the
  receipt uses the first three.
- `bot::BotRequestReceipt { request_id, to, purpose: BotRequestPurpose,
  status: BotRequestStatus }`.
- `bot::BotCliBot { name, agent_label, paused, turn: Option<TurnStatus>,
  needs_you: u32 }` and `bot::BotCliRoster { bots: Vec<BotCliBot> }`.
- `Request::BotRequestSend { id, to, purpose, text }` as `bot.request.send`;
  `Request::BotCliList { id }` as `bot.cli.list`. Both are capability-only; an
  owner connection gets `invalid_argument`.
- No new event. Request, status, answer, and error messages travel as
  `Event::BotChatMessage` with the `bot_request` body marker, under the existing
  `bots` feature.
- `MessageKind` is unchanged. The marker:
  `"bot_request": { "id", "kind": "sent"|"request"|"status"|"answer"|"error",
  "from", "to", "purpose", "depth" }`.

### Store (`crates/bots/src/schema.rs`, `store.rs`)

Migration 3:

```sql
CREATE TABLE bot_requests (
    id TEXT PRIMARY KEY,
    from_bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    from_chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
    from_turn_id TEXT NOT NULL,
    to_bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    to_chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL CHECK (purpose IN ('status','question','handoff')),
    text TEXT NOT NULL,
    depth INTEGER NOT NULL,
    root_request_id TEXT REFERENCES bot_requests(id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (status IN ('queued','running','delivered','answered','failed')),
    answer TEXT,
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    answered_at INTEGER
);
CREATE INDEX bot_requests_queue ON bot_requests(to_chat_id, status, created_at);
CREATE INDEX bot_requests_sender ON bot_requests(from_chat_id, created_at);
```

- `BotRequestRecord`, `NewBotRequest`, `BotRequestStatus`.
- `BotStore::create_request`, `request(id)`, `queued_requests(to_chat_id)`,
  `mark_request_running(id)`, `mark_request_delivered(id)`,
  `mark_request_answered(id, answer)`, `mark_request_failed(id, error)`,
  `mark_running_requests_failed(error)`, `requests_to(bot_id)`,
  `requests_from(bot_id)`.
- `delete_bot` already deletes the bot; the foreign keys cascade requests.

### Bots crate (`crates/bots`)

- `request.rs` (new): `MAX_DEPTH = 3`, `MAX_QUEUED = 16`, `resolve_target`,
  `validate_send`, `request_context`, `answer_context`, and the line text for a
  `bot_request` marker. `TEXT_CAP` and `MESSAGE_CAP` stay in `chat.rs`/store
  as they are.
- `service.rs`: `BotService::request_send(&BotCaller, to, purpose, text)`,
  `BotService::cli_roster(&BotCaller)`, and `BotService::resume_requests()`.
  `request_send` resolves the sender and target, applies the policy, asks
  `ChatManager` for the sender turn's depth and chain root, and delegates
  delivery. `resume_requests` is called by `gokod` after open.
- `chat.rs`:
  - `TurnOrigin::{Owner, Request { request_id, root_request_id, from_bot_name,
    purpose, depth, text }, Answer { request_id, root_request_id,
    from_bot_name, purpose, depth, answer }}` on `TurnJob` and `RunningTurn`.
  - `ChatSlot.queued: VecDeque<QueuedTurn>`; `QueuedTurn` carries its origin.
  - `ChatManager::running_chain(chat_id, turn_id) -> Result<(u32,
    Option<String>), BotError>`; `send_request(...) -> BotRequestReceipt`;
    `deliver_answer(...)`; `fail_requests_to(bot_id, reason)`;
    `resume_requests()`.
  - `start_turn` takes the origin; `execute_turn` persists the user message for
    an owner or request origin (with the `bot_request` marker for a request),
    skips it for an answer origin, prepends the hidden block, and persists the
    block as a `context` message; `finish_turn` routes a request outcome and
    starts the next queued turn.
- `preamble.rs`: `TOOL_RULES` and `## Commands` gain `bot list` and `bot send`;
  a `## Bot requests` section explains the purposes, the depth, that an answer
  arrives as a new turn, and that a request cannot change the bot's settings.
- `lib.rs`: add `request`.
- `capability.rs`: `CapabilityRegistry::rearm(token, turn_id) -> bool`; `authenticate` refuses an expired
  token without forgetting it; `revoke` forgets it. `chat.rs` keeps the live session's token beside the session and
  revokes it wherever the session closes.

### Daemon (`crates/daemon/src/server.rs`, `crates/daemon/src/main.rs`)

- Dispatch `bot.request.send` and `bot.cli.list` for `Caller::Bot`; an owner
  connection gets `invalid_argument`.
- `bot_request_allowed` includes both; `request_bot_id` stays as it is because
  neither request carries a `bot_id`.
- After `BotService::open`, `gokod` calls `BotService::resume_requests()` so
  queued requests start on a restart.

### CLI (`crates/cli`)

- `args.rs`: `Command::BotList { json }` and `Command::Send { to, purpose,
  text, json }`; the usage text lists both.
- `commands.rs`: `BotCliList` and `BotRequestSend`; plain text and `--json`
  output; the existing exit-code rules.

### App (`apps/rune/src/bots/chat.rs`)

- `message_view` reads `message.body["bot_request"]` and renders the line and
  the label. No state or protocol handling changes; the messages arrive through
  the existing chat history and `bot.chat.message` event.

## Verification

- `cargo test -p protocol`: the new purpose, status, receipt, roster, and both
  requests round-trip; existing requests still parse.
- `cargo test -p bots`:
  - migration 3 on a fresh and a Phase 1 database; request rows, queue order,
    status transitions, and cascade on bot deletion;
  - policy: self, unknown, paused, empty and oversized text, depth, queue full,
    sender turn not running;
  - runtime with the fake ACP agent: a handoff from A starts B's turn, B's final
    text becomes A's answer turn; a question with an empty answer gets the
    placeholder; status writes a message, is `delivered`, and starts no turn; a
    busy target queues FIFO; the 17th is refused; an answer turn keeps the chain
    depth; a paused or deleted target and a paused sender; a target turn
    cancelled or errored; a permission card inside a request turn; restart with
    running and queued requests; a request turn writes exactly one marked user
    message and an answer turn writes none (the answer message is already
    persisted); the hidden blocks are in the prompt and the `context` messages.
- `cargo test -p goko-cli`: parse `bot list` and `bot send`; a fake daemon
  returns a roster and a receipt; a domain error exits 1; usage exits 2.
- `cargo test -p daemon --test bots_ipc`: a real `gokod` in a temp `GOKO_HOME`
  with the fake ACP agent; a capability sends a handoff to a second bot, the
  target answers, and the sender receives a turn; `bot.cli.list` returns the
  roster; an owner connection is refused; self, paused, depth, and queue
  refusals; a restart resumes a queued request and fails a running one.
- `cargo test -p goko-rune bots`: the request, status, answer, and error lines,
  the bot label instead of "You", and the danger color.
- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D
  warnings`, `cargo test --workspace`.
- App check with `agent-desktop` on a fresh `target/Goko.app` copy, a unique
  bundle name, Goko window only, headless: two bots with the fake ACP agent, a
  handoff, the request line in the target chat, and the answer line in the
  sender chat, with accessibility-tree or window-screenshot evidence for each
  step.
- Limit: the automated checks use the fake ACP agent; a real agent's behavior is
  a manual smoke test, as in Phase 1. The app check proves the UI lines and the
  routing, not a real agent's answer quality.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md) — the requirements this change
  adds and modifies.
- [Gokod daemon](../../../../llm/domains/gokod-daemon.md) — transport, auth, and
  versioning.
- [Rune chrome](../../../../llm/domains/rune-chrome.md) — the Bots view.
