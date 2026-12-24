# Mobile Bots tasks

## Design

[Mobile Bots](design.md)

## Global Constraints

- The bridge forwards only the bot requests listed in the design, each scoped to a granted bot and its Home chat; the phone never sends raw RPC.
- Every phone action is explicit and sent once; a lost receipt is **Outcome unknown** and is never retried.
- `gokod` stays on authenticated local IPC; the bridge never writes `bot.db` and never reads `goko.db`.
- The terminal path, its grants and its version gate (`gokod` ≥ 0.1.5) are unchanged.

## Impact map

- Entry: `crates/remote/src/live.rs::run` (the authenticated phone socket) and `crates/remote/src/admin.rs::handle`; `apps/mobile-web/src/main.ts`; `apps/rune/src/settings.rs::mobile_access_panel`.
- Flow: phone -> `/api/v1/live` -> `live.rs` -> new `bots.rs` allowlist -> `ipc.rs::DaemonClient` (owner) -> `gokod` `bot.*` -> `BotService`; events: `events.subscribe {features: ["bots"]}` -> `bots.rs` filter by shared bot id / Home chat id -> phone. Rune -> `admin.sock` `share_bot`/`unshare_bot` -> `access.rs`. Pending approval.
- State changes: `GOKO_HOME/mobile/state.json` version 2 with `bot_grants` (version 1 loads with none). No change to `bot.db`, `goko.db` or the terminal grants. Pending approval.
- External effects: the phone can send chat messages, cancel turns, answer permission requests, comment on and close or cancel items of shared bots through the daemon; nothing else. Pending approval.
- Change candidates: `crates/remote/src/{access,admin,bridge,ipc,live,wire}.rs`, new `crates/remote/src/bots.rs` and `crates/remote/tests/mobile_bots.rs`, `crates/remote/Cargo.toml` (dev-dependency on `bots`), `apps/mobile-web/{index.html,src/main.ts,src/bots.ts,src/styles.css,test/bots.test.mjs}`, `apps/rune/src/{mobile,settings,view_tests}.rs`, README, wiki.
- Verification: `cargo test -p remote` (unit and the new bot integration suite with `BotService` and the fake ACP agent), `npm --prefix apps/mobile-web run check`/`build`, `cargo test -p goko-rune mobile`, workspace build/fmt/clippy/test, a real-address check, and the real-phone pilot.
- Verified at: `8ae542d420713eba7eb5c335bfeb5f47013986ba` (branch `feat/mobile-bots`).

## Tasks

### Task 1 - Record bot grants in the bridge

Files: `crates/remote/src/access.rs::Access`/`State`/`validate_state`, `crates/remote/src/admin.rs::Command`/`Status`, `crates/remote/src/bridge.rs::Bridge::command`/`status_with`, `crates/remote/tests/mobile_api.rs`.

Interfaces: Produces `Command::ShareBot {bot_id, label}`, `Command::UnshareBot {bot_id}`, `Status.bot_grants: [{bot_id, label}]` and `Status.bots: {ready, reason}` for Tasks 2 and 4.

Change: `state.json` version 2 adds `bot_grants` (at most 16, bounded printable labels, non-empty bot ids); a version-1 file loads with none and is written as version 2 on the next change. Share and Unshare bump the revision so open streams revalidate; Revoke keeps bot grants (as it keeps session grants); Disable clears them. `bots.ready` is true when the daemon answers `bot.list`, otherwise the reason (older than 0.2.0, bot service unavailable).

Verify: `cargo test -p remote`: a version-1 state loads with no bot grants and the next share writes version 2; a 17th bot, an empty id and a label with a control character are refused; unshare removes one grant; revoke keeps them and disable clears them across a restart; status names no secret; `bots.ready` is false with a 0.1.5 fake daemon and true with an in-process daemon running `BotService`.

Progress: todo
Result: none

### Task 2 - Relay shared bots to the phone

Files: `crates/remote/src/bots.rs` (new), `crates/remote/src/live.rs::run`, `crates/remote/src/wire.rs::ClientMessage`/`ServerMessage`, `crates/remote/src/ipc.rs::DaemonClient`, `crates/remote/Cargo.toml` (dev-dependency on `bots`), `crates/remote/tests/mobile_bots.rs` (new).

Interfaces: Consumes Task 1's grants; produces the phone protocol in the design (`bots`, `bot.open`, `bot.history`, `bot.send`, `bot.cancel`, `bot.answer`, `bot.items`, `bot.item`, `bot.comment`, `bot.close` and the server messages) for Task 3.

Change: Map each client message to exactly one allowed daemon request with the granted `bot_id` and its Home `chat_id`; refuse anything else with `bot_not_granted` or `too_large` (text over 12 KiB). Subscribe once per authenticated phone with `features: ["bots"]`; forward chat events only for the open bot (matched by `chat_id`), status and Needs-you updates only for shared bots, and refresh the open bot's items on `bot.item.updated` instead of forwarding it. One open bot at a time; a strictly increasing `action_id` across bot actions, a repeated id answered with its first receipt and never forwarded twice; `sent`/`not_sent` with the daemon's reason/`unknown`. A bounded per-phone queue drops the bot stream on overrun. Revalidate grants on every request and on each admin revision; close the open bot on unshare, deletion or revoke.

Verify: `cargo test -p remote --test mobile_bots` with an in-process `gokod` running `BotService` and the fake ACP agent: only shared bots are listed and an unshared bot's events never arrive; open, stream and history paging; send while running queues once and a third send is not sent (`busy`); Stop cancels; a permission answer from the phone closes the card, and a late answer after a desktop answer is not sent; comment, close and cancel an item, and a status other than done/cancelled never reaches the daemon; a foreign chat id is refused; 12 KiB is enforced; a repeated action id is not resent; unshare and revoke close the open bot; a 0.1.5 daemon gives `bots_unavailable` while terminals still list. `cargo clippy -p remote --all-targets -- -D warnings`.

Progress: todo
Result: none

### Task 3 - Add the Bots tab to the phone page

Files: `apps/mobile-web/index.html`, `apps/mobile-web/src/main.ts`, `apps/mobile-web/src/bots.ts` (new), `apps/mobile-web/src/styles.css`, `apps/mobile-web/test/bots.test.mjs` (new).

Interfaces: Consumes Task 2's protocol on the existing authenticated socket; Terminals keeps `live.ts` unchanged.

Change: Bots and Terminals tabs. Bots list with status and Needs-you counts; bot screen with Chat (history, Load earlier, streamed text, tool cards capped at 20 lines or 8 KiB with Show more, hidden `context` messages, permission cards with one button per offered option, composer with Send and Stop) and Items (Needs-you first, closed toggle, detail with events, Comment, Close, Cancel); the "Runs tools without asking" header for `auto` bots; receipts as Sent, Not sent with the reason, or Outcome unknown; no automatic resend.

Verify: `npm --prefix apps/mobile-web run check` with new Node tests (list updates, stream assembly into one message, a permission card closing on `bot.permission.closed` and on a sent answer, receipts for each outcome, a reconnect re-opening the chat without resending, the 12 KiB cap) and `npm --prefix apps/mobile-web run build`.

Progress: todo
Result: none

### Task 4 - Share bots from Rune's Mobile Access panel

Files: `apps/rune/src/mobile.rs::MobileAction`, `apps/rune/src/settings.rs::mobile_access_panel`, `apps/rune/src/view_tests.rs`.

Interfaces: Consumes Task 1's admin commands and `Status.bots`/`bot_grants`; reads bots from `State::bots`.

Change: A Shared bots field lists the daemon's bots with Share/Unshare, sends the bot id and its name bounded to 64 characters, shows the `auto` warning before and after sharing, lists a granted bot that no longer exists as "(deleted)" with Unshare, and says bots need a newer daemon when `bots.ready` is false.

Verify: `cargo test -p goko-rune mobile`: Share sends `ShareBot` with the bot id and label; the `auto` warning appears for an `auto` bot only; Unshare and the deleted-bot row; the older-daemon text with no Share; the terminal section unchanged. `cargo clippy -p goko-rune --all-targets -- -D warnings`.

Progress: todo
Result: none

### Task 5 - Document and verify the integrated path

Files: `README.md` (Mobile Access), `docs/llm/domains/mobile-remote.md`, `docs/llm/domains/rune-chrome.md`, this change's `delta.md` and a `handoff.md`.

Interfaces: Consumes Tasks 1–4 and the requirement delta.

Change: The README Mobile Access section adds sharing bots and using them from the phone, with the `auto` warning. Merge the delta through `document-wiki` (`MRE-bot-remote`, `RNC-mobile-bot-sharing`) and update the mobile remote page's flow, state, constraints, error paths, tests and sources.

Verify: `cargo build --workspace`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, npm `check`/`build`; the wiki validator reports no new error (the existing `docs/llm/domains/goko-bots.md` format errors from Goko Bots are reported, not fixed here); a real-address check in a temporary home with the fake agent: list, open, send, a permission answer and an item close over `http://<tailscale IPv4>:47821`. Cannot verify from fixtures: a real phone on cellular with a real bot and a real permission prompt; that stays the pilot gate.

Progress: todo
Result: none

## Files inspected, no change

- `crates/protocol/src/bot.rs` — `BotInfo.chat_id`, `BotPermission`/`BotPermissionOption`, `BotItem` (no bot id), `BotMessage` and the event shapes the relay filters.
- `crates/daemon/src/server.rs` — `events.subscribe` `features: ["bots"]` and the owner/bot caller split; the bridge connects as owner.
- `docs/agent-devkit/changes/archive/2026-11-23-goko-bots/design.md` — the request table, first-answer-wins permissions and owner item rules.
- `crates/remote/src/live.rs`, `wire.rs`, `ipc.rs`, `access.rs` — the existing terminal protocol, receipts and grant revalidation the bot relay mirrors.

## Approval Gate

Status: pending

## Decision Log

- 2026-11-23: The owner chose to build remote access for bots on `feat/mobile-bots` after committing `feat/mobile-remote` and `feat/goko-bots` and merging them; the phone gets the full bot flow (list, chat, send and Stop, permission answers, items) and keeps the Terminals tab; bots are shared one by one in Rune.
