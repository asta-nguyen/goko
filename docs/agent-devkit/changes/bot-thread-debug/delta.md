# Delta

Merged into docs/llm/: 2026-11-26

Approved: 2026-11-26 — copy a thread ID, inspect a thread's posts, runs, transcripts and usage, and keep each chat's last ACP usage on disk

## ADDED Requirements

### BOT-thread-debug

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT; `BOT-team-chat` covers thread projects, mentions and Stop, `BOT-usage` covers the header meter, and no requirement covers copying a thread ID or inspecting a thread for support.

Requirement:

````md
### BOT-thread-debug

The system SHALL offer **Copy thread ID** for the open thread and a **Debug** page that lists the thread's ID, team, project, timestamps, posts (sequence, sender, status, chat and run IDs, time), linked runs with their candidate commit and checks, each post chat's last reported context and cost with a thread total, and a **Copy JSON** action; a post whose turn has a chat can load that chat's persisted transcript on the page.

#### Scenario: Copying a thread ID

- GIVEN a team thread is open
- WHEN the owner presses Copy thread ID
- THEN the clipboard holds the thread's UUID and the app says it copied

#### Scenario: Inspecting a failed thread

- GIVEN a thread whose member turn ended in error
- WHEN the owner opens Debug
- THEN the page names the thread ID, shows that post's status and chat ID, and loads the chat transcript with the failure text

#### Scenario: Totals without cost data

- GIVEN two member chats whose agents reported context but no cost
- WHEN the owner opens Debug
- THEN the page shows each chat's "<used> / <size> context" and says no cost was reported, without inventing an amount

Evidence: `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_chat/debug.rs`, `apps/rune/src/view_tests.rs`, `crates/protocol/src/team.rs`
````

## MODIFIED Requirements

### BOT-usage

Previously: the last ACP `usage_update` of each chat lived only in memory and was shown in the Bots header.

Baseline:

````md
### BOT-usage

The system SHALL keep the latest ACP `usage_update` of each chat in memory, emit it as `bot.chat.usage` when it changes, return it with `bot.chat.open`, and show it in the Bots header as "<used> / <size> context" with the cost when the agent reports one.

#### Scenario: Claude reports usage

- GIVEN a Claude bot whose agent sends `usage_update` with `used` 15022, `size` 200000, and a USD cost of 0.03
- WHEN the owner looks at the Bots header
- THEN it shows "15k / 200k context · $0.03"

Evidence: `crates/bots/src/acp_driver.rs`, `crates/bots/src/chat.rs`, `crates/protocol/src/bot.rs`, `apps/rune/src/bots.rs`
````

Replacement:

````md
### BOT-usage

The system SHALL keep the latest ACP `usage_update` of each chat in memory and on disk, emit it as `bot.chat.usage` when it changes, return it with `bot.chat.open`, `bot.chat.history` and each thread post's chat, and show it in the Bots header as "<used> / <size> context" with the cost when the agent reports one. A chat's saved usage survives a daemon restart; a chat that never reported usage has none.

#### Scenario: Claude reports usage

- GIVEN a Claude bot whose agent sends `usage_update` with `used` 15022, `size` 200000, and a USD cost of 0.03
- WHEN the owner looks at the Bots header
- THEN it shows "15k / 200k context · $0.03"

#### Scenario: Usage after a restart

- GIVEN a chat whose last turn reported 15022 of 200000 context
- WHEN the daemon restarts and the owner reopens that chat
- THEN the header and the thread Debug page still show "15k / 200k context"

Evidence: `crates/bots/src/acp_driver.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/schema.rs`, `crates/protocol/src/bot.rs`, `apps/rune/src/bots.rs`
````
