# Delta

Merged into docs/llm/: 2026-11-24

## ADDED Requirements

### BOT-launch

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT (only `docs/llm/domains/goko-bots.md`); no existing requirement covers launch specs or the agent options probe.

Requirement:

````md
### BOT-launch

The system SHALL start a bot's agent from its launch spec (Devin `devin acp --process-model in-process`, Claude `npx -y @zed-industries/claude-agent-acp`, OpenCode `opencode acp`, Gemini `gemini --experimental-acp`, Codex `npx -y @zed-industries/codex-acp`) when the bot's stored command is empty, or from the stored Settings command otherwise, then add the spec's permission-mode environment or arguments and the bot's extra arguments, and answer the owner-only `bot.agent.options` by starting the agent in a new temporary directory, reading its `configOptions` within 60 seconds, closing and deleting the probe session where advertised, and caching the result for 10 minutes per agent and command.

#### Scenario: A Devin bot on the built-in command

- GIVEN a Devin bot whose stored command is empty
- WHEN its next turn starts
- THEN the daemon runs `devin acp --process-model in-process` in the bot home

#### Scenario: Agent options for the dialog

- GIVEN the owner opens the create dialog with OpenCode selected
- WHEN the app sends `bot.agent.options`
- THEN the reply lists OpenCode's models and the permission modes `ask`, `accept-edits`, `full-access`, and `read-only`, and a second request within 10 minutes reuses it

Evidence: `crates/bots/src/launch.rs`, `crates/bots/src/options.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`
````

### BOT-model

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT; no existing requirement covers a bot's model or effort.

Requirement:

````md
### BOT-model

The system SHALL store an owner-chosen model and effort per bot (none meaning the agent's default) and, before each prompt, send `session/set_config_option` for the session option whose category is `model` or `thought_level` when the bot's value differs from the session's current value, adding one chat `error` message and continuing on the agent's value when the agent does not list or rejects it.

#### Scenario: A chosen model

- GIVEN a Devin bot with model `swe-2-flash-medium` and a session on another model
- WHEN the owner sends a message
- THEN the daemon sets the `model` option to `swe-2-flash-medium` before the prompt

#### Scenario: A model the agent no longer lists

- GIVEN a bot whose stored model is not among the agent's model values
- WHEN the owner sends a message
- THEN the chat gets an `error` message naming the model and the turn runs on the agent's default

Evidence: `crates/bots/src/acp_driver.rs`, `crates/app-core/src/acp.rs`, `crates/bots/src/store.rs`, `crates/bots/src/schema.rs`
````

### BOT-usage

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT; no existing requirement covers context use or cost.

Requirement:

````md
### BOT-usage

The system SHALL keep the latest ACP `usage_update` of each chat in memory, emit it as `bot.chat.usage` when it changes, return it with `bot.chat.open`, and show it in the Bots header as "<used> / <size> context" with the cost when the agent reports one.

#### Scenario: Claude reports usage

- GIVEN a Claude bot whose agent sends `usage_update` with `used` 15022, `size` 200000, and a USD cost of 0.03
- WHEN the owner looks at the Bots header
- THEN it shows "15k / 200k context · $0.03"

Evidence: `crates/bots/src/acp_driver.rs`, `crates/bots/src/chat.rs`, `crates/protocol/src/bot.rs`, `apps/rune/src/bots.rs`
````

## MODIFIED Requirements

### BOT-permissions

Previously: three modes answered only by the daemon (`ask`, `auto` meaning allow everything, `read-only` denying four tool kinds).

Baseline:

````md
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
````

Replacement:

````md
### BOT-permissions

The system SHALL apply the bot's permission mode (`ask`, `accept-edits`, `auto`, `full-access`, `read-only`, offered per agent by its launch spec) through its `mode` option, environment, or arguments when specified, end the turn with an error before prompting when a stored mode is not offered or a mode set through the `mode` option cannot be applied (except `full-access` for the latter), and answer the agent's permission requests with a card for `ask`, `accept-edits`, and `auto`, the first allow option for `full-access`, and for `read-only` allow only tool kinds `read`, `search`, `think`, and `fetch` and reject the rest. A card survives an app disconnect, the first answer wins, and a turn end closes every card.

#### Scenario: The owner allows an edit

- GIVEN a Claude bot in `ask`, whose agent runs in mode `default` and requests permission to edit
- WHEN the owner answers with the allow option
- THEN the daemon writes that option to the agent and the turn continues

#### Scenario: Read-only rejects leaving plan mode

- GIVEN a Claude bot in `read-only`, whose agent runs in mode `plan`
- WHEN the agent requests permission for a `switch_mode` tool call
- THEN the daemon chooses a reject option without a card

#### Scenario: A mode the agent does not list

- GIVEN a Devin bot in `auto` whose agent's `mode` option does not list `smart`
- WHEN the owner sends a message
- THEN the turn ends with an error and no prompt reaches the agent

#### Scenario: An existing Codex read-only bot

- GIVEN a Codex ACP bot saved in `read-only`
- WHEN the owner sends a message
- THEN the turn ends with an error before prompting and the saved mode stays `read-only`

Evidence: `crates/bots/src/acp_driver.rs`, `crates/bots/src/launch.rs`, `crates/bots/src/chat.rs`
````

### BOT-ui

Previously: gated on `gokod` 0.2.0, with a three-mode permission row and no model, effort, or usage display.

Baseline:

````md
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
````

Replacement:

````md
### BOT-ui

The system SHALL add a Bots segment beside Terminal and Editor, render a bot list with agent, status, and Needs-you badge, Home with Needs-you/In progress/Planned/Closed groups and item actions, Chat with streamed Markdown, tool cards (20 lines or 8 KiB before Show more), permission cards, a composer (Enter sends, Shift+Enter inserts a newline), Stop and a queued indicator, a header with the bot's model, effort, and usage, create/edit/delete dialogs whose Model and Effort selects and permission-mode buttons come from `bot.agent.options`, and disable the segment with an explanation when `gokod` is older than 0.3.0.

#### Scenario: An old daemon

- GIVEN `gokod` 0.2.x
- WHEN the app opens
- THEN the Bots segment is disabled and explains that gokod 0.3.0 or newer is needed

#### Scenario: A permission card

- GIVEN an `ask` bot waiting on a permission request
- WHEN the owner opens Chat
- THEN the card lists the ACP options and the first answer closes it

#### Scenario: Options fail to load

- GIVEN Gemini without an API key
- WHEN the owner selects Gemini in the create dialog
- THEN the dialog shows the error, its hint, and Retry, and the bot can still be saved with Agent default

Evidence: `apps/rune/src/bots.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/list.rs`, `apps/rune/src/bots/home.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/create.rs`, `apps/rune/src/view_tests.rs`, `apps/rune/src/chrome.rs`
````
