# Design: Mobile Bots

## Goal

From a paired phone, on cellular, the owner sees the Goko bots they shared,
which of them need them, reads and continues a bot's Home chat, answers its
permission requests, and keeps its items moving, without being at the Mac.
The phone talks to the same bots, chats and items as the Bots view in Rune;
nothing is copied or synced.

## Scope

- Builds on Mobile Remote v1 (tailnet listener, pairing, one authenticated
  browser, admin socket) and Goko Bots Phase 1 (`bot.*` requests and events in
  `gokod` 0.2.0). Branch `feat/mobile-bots`.
- The phone page gets two tabs, **Bots** and **Terminals**. Terminals is the
  existing shared-session view, unchanged.
- Bots: a list of shared bots with name, agent, status (idle, running, waiting
  for permission, error) and a Needs-you count; a bot screen with **Chat**
  (history, streamed reply, tool cards, permission cards, composer, Send, Stop)
  and **Items** (Needs-you first, item detail with its events, Comment, Close,
  Cancel).
- Sharing is per bot: the owner shares bots one by one in Rune's Mobile Access
  panel; up to 16 bots. Grants are keyed by bot id and survive restarts.
- Not in this change: creating, editing, pausing or deleting a bot, changing
  its permission mode or memory, adding items, other chats than Home, push
  notifications, and any bot request not listed below.

Constraints shared by all tasks:

- The bridge forwards only the bot requests listed under Interfaces, each
  scoped to a granted bot and its Home chat; the phone never sends raw RPC.
- Every phone action is explicit and sent once; a lost receipt is
  **Outcome unknown** and is never retried.
- `gokod` stays on authenticated local IPC; the bridge never writes `bot.db`
  and never reads `goko.db`.
- The terminal path, its grants and its version gate (`gokod` ≥ 0.1.5) are
  unchanged.

## Behavior

### Sharing a bot (Rune)

1. Mobile Access lists the daemon's bots (Rune's existing `bot.list`) under
   **Shared bots** with Share/Unshare. A bot in `auto` permission mode shows a
   warning before and after sharing: "This bot runs tools without asking. A
   message from your phone can run commands as you."
2. Share sends the bot id and a bounded label (the bot name) to the bridge.
   Unshare, Revoke and Disable apply at once to further requests and close the
   phone's open bot screen when it is affected.
3. With `gokod` older than 0.2.0 the section says bots need a newer daemon;
   the terminal section keeps working.

### Using a shared bot (phone)

- **Bots list.** Only shared bots that still exist, with live status and
  Needs-you counts (open permission requests plus items in `needs_you`).
  Status and counts update while the page is open.
- **Chat.** Opening a bot loads its Home chat's newest 100 messages; **Load
  earlier** pages back. Text streams while the agent writes. Tool calls show as
  cards, at most 20 lines or 8 KiB with Show more. Hidden `context` messages
  are not shown. While a turn runs the composer shows **Stop**; a send while a
  turn runs queues one more turn, as on the desktop.
- **Permission.** A pending request shows its tool call and one button per
  option the agent offered (for example Allow once, Always allow, Deny). The
  first answer wins, from the phone or the desktop; the card then closes
  everywhere. An answer that arrives after the request closed is **Not sent**
  ("already answered").
- **Items.** Open items with Needs-you first; Closed behind a toggle. An item
  shows its description, done-means and event log. **Comment** adds an owner
  comment; **Close** sets `done`; **Cancel** sets `cancelled`. A comment does
  not start a turn (the bot reads it next turn).
- **Receipts.** Send, Stop, an answer, a comment, Close and Cancel each get
  **Sent**, **Not sent** with the daemon's reason (paused, busy, too large,
  already answered, not shared), or **Outcome unknown** when the connection
  drops first. Nothing is resent automatically; after a reconnect the history
  shows what landed.

## Edge cases

| Case | Required behavior |
|---|---|
| `gokod` older than 0.2.0, or the bot service unavailable | The Bots tab says bots are unavailable and why; Terminals still works. |
| Bot unshared, deleted, or access revoked while its screen is open | The screen closes with the reason; no further bot data or action for it. |
| Bot paused, or a turn already queued | Send is **Not sent** with the daemon's reason; nothing is queued by the bridge. |
| Permission answered on the desktop first | `bot.permission.closed` closes the card; a late phone answer is **Not sent**. |
| Daemon restart mid-turn | The chat shows the turn as interrupted from history; grants remain; the phone re-opens the chat. |
| Connection drops after an action | **Outcome unknown**; no retry; the reopened history shows the result. |
| A message over 12 KiB UTF-8 | Refused on the phone and by the bridge before the daemon. |
| A chat event for a bot that is not shared, or not the open bot | Never reaches the phone; status and counts come only for shared bots. |
| More bot traffic than the phone reads (fast streaming) | The bot stream is dropped and the phone re-opens the chat from history; the bot keeps running. |
| An item event (it carries no bot id) | The bridge refreshes the open bot's item list from the daemon; the raw event is not forwarded. |
| Bot in `auto` mode | Rune warns on share; the phone's bot header says "Runs tools without asking". |

## Interfaces

**Daemon (unchanged).** The bridge uses the owner connection for `bot.list`,
`bot.chat.open`, `bot.chat.history`, `bot.chat.send`, `bot.chat.cancel`,
`bot.permission.answer`, `bot.item.list`, `bot.item.get`, `bot.item.set`
(`status` `done` or `cancelled` only) and `bot.item.comment`, and one
`events.subscribe {features: ["bots"]}` connection per authenticated phone.
Every request carries a granted `bot_id`, and `chat_id` must be that bot's
Home chat (`BotInfo.chat_id`). Chat events are matched by `chat_id`,
`bot.updated` by bot id.

**Bridge state and admin.** `state.json` moves to version 2 with
`bot_grants: [{bot_id, label}]` (at most 16); a version-1 file loads with no
bot grants and is written as version 2 on the next change. New admin commands
`share_bot {bot_id, label}` and `unshare_bot {bot_id}`; `Status` gains
`bot_grants` and `bots: {ready, reason}` (ready when `gokod` ≥ 0.2.0 answers
`bot.list`).

**Phone protocol (`wire.rs`, same `/api/v1/live` socket, `v: 1`).**

- Client: `bots`; `bot.open {bot_id}`; `bot.history {bot_id, before_seq}`;
  `bot.send {bot_id, action_id, text}`; `bot.cancel {bot_id, action_id}`;
  `bot.answer {bot_id, action_id, request_id, option_id}`;
  `bot.items {bot_id, include_closed}`; `bot.item {bot_id, number}`;
  `bot.comment {bot_id, action_id, number, text}`;
  `bot.close {bot_id, action_id, number, status: done|cancelled}`.
- Server: `bots {bots: [{bot_id, label, agent_label, permission_mode, status,
  needs_you, last_activity_at}]}`; `bot.chat {bot_id, messages, turn,
  has_more}`; `bot.history {bot_id, messages, has_more}`; `bot.delta {bot_id,
  message_id, text}`; `bot.message {bot_id, message}`; `bot.turn {bot_id,
  turn}`; `bot.permission {bot_id, request}`; `bot.permission.closed {bot_id,
  request_id}`; `bot.items {bot_id, items}`; `bot.item {bot_id, item, events}`;
  `bot.receipt {bot_id, action_id, outcome: sent|not_sent|unknown, reason?}`;
  and `error` codes `bots_unavailable`, `bot_not_granted`, `too_large`.
- `action_id` is strictly increasing per connection across bot actions; a
  repeated id gets its first receipt again and is not forwarded twice. One bot
  is open at a time; opening another closes the first stream.

**Web.** `apps/mobile-web` adds the Bots tab, list, chat and items views and a
testable bot state module beside `live.ts`; Terminals keeps `live.ts`.

**Rune.** `settings.rs::mobile_access_panel` adds Shared bots from
`State::bots`, with the `auto` warning; `mobile.rs` adds `ShareBot` and
`UnshareBot` actions.

## Verification

- Bridge unit tests: state v1 → v2 load, bot grant caps and labels, the
  request allowlist and scoping (wrong bot, foreign chat id, a status other
  than done/cancelled), the 12 KiB cap, and event filtering by chat id.
- Bridge integration tests with an in-process `gokod` running `BotService` and
  the fake ACP agent: list only shared bots, open a chat, receive a streamed
  reply, answer a permission request (and a late answer after the desktop
  answered), cancel, comment and close an item, unshare and revoke closing the
  bot screen, an old daemon reporting bots unavailable, and no duplicate send
  for a repeated action id.
- Web: Node tests for the bot state (list updates, stream assembly, permission
  card lifecycle, receipts, reconnect without retry); TypeScript and the
  production build.
- Rune: view tests for Shared bots, the `auto` warning and the old-daemon text.
- Workspace build, fmt, clippy and tests; a real-address check like Mobile
  Remote v1 Task 13 against a temporary home with the fake agent.
- Pilot gate (cannot be verified by fixtures): a real phone on cellular chats
  with a real bot, answers a real permission request, and closes an item.

## Related context

- [Mobile remote](../../../llm/domains/mobile-remote.md)
- [Goko bots](../../../llm/domains/goko-bots.md)
- [Rune chrome](../../../llm/domains/rune-chrome.md)
