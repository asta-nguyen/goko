# Delta

## ADDED Requirements

### MRE-bot-remote

Page: `docs/llm/domains/mobile-remote.md`
Search: checked every MRE requirement on `docs/llm/domains/mobile-remote.md` and the BOT requirements on `docs/llm/domains/goko-bots.md`; none covers bot access from the phone.

Requirement:

````md
### MRE-bot-remote

The system SHALL let the paired phone list only the bots the owner shared, open each one's Home chat with paged history and streamed replies, send, stop, answer permission requests, and comment on, close or cancel its items, forwarding only those bot requests scoped to a granted bot and its Home chat, sending each action once and reporting it as sent, not sent with the reason, or outcome unknown.

#### Scenario: answer a permission request from the phone

- GIVEN a shared bot whose turn waits for permission
- WHEN the owner chooses one of the offered options on the phone first
- THEN the daemon answers the agent with that option, the card closes on the phone and the desktop, and a later answer from either side is not sent

#### Scenario: an unshared bot

- GIVEN a bot that is not shared, or was unshared while its chat is open
- WHEN the phone asks for it or an event for its chat arrives
- THEN the phone receives no bot data, no request reaches the daemon for it, and an open chat closes with the reason

#### Scenario: an older daemon

- GIVEN `gokod` older than 0.2.0
- WHEN the phone opens the Bots tab
- THEN it says bots are unavailable and why, and Terminals still works

Evidence: `crates/remote/src/bots.rs`, `crates/remote/src/live.rs`, `crates/remote/src/wire.rs`, `crates/remote/src/access.rs`, `crates/remote/tests/mobile_bots.rs`, `apps/mobile-web/src/bots.ts`
````

### RNC-mobile-bot-sharing

Page: `docs/llm/domains/rune-chrome.md`
Search: checked every RNC requirement on `docs/llm/domains/rune-chrome.md`; `RNC-mobile-access` (owned by the open Mobile Remote v1 change) covers terminal sessions only, and none covers sharing bots.

Requirement:

````md
### RNC-mobile-bot-sharing

The system SHALL list the daemon's bots in Mobile Access under Shared bots with Share and Unshare, warn before and after sharing a bot in `auto` permission mode that a message from the phone can run commands without asking, send only the bot id and a bounded label to the bridge, and say that bots need a newer daemon when `gokod` is older than 0.2.0 while terminal sharing keeps working.

#### Scenario: share a bot in auto mode

- GIVEN a bot in `auto` permission mode and `gokod` 0.2.0 or newer
- WHEN the local owner chooses Share
- THEN the panel shows the warning, the bridge records the bot id, and the phone then lists that bot and no unshared one

#### Scenario: an older daemon

- GIVEN `gokod` older than 0.2.0
- WHEN the owner opens Mobile Access
- THEN Shared bots says bots need a newer daemon and offers no Share, and the terminal sessions can still be shared

Evidence: `apps/rune/src/settings.rs`, `apps/rune/src/mobile.rs`, `apps/rune/src/view_tests.rs`, `crates/remote/src/admin.rs`
````
