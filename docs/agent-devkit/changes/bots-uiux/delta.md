# Delta

Merged into docs/llm/: 2026-11-25
Approved: 2026-11-25 — Bots UI/UX: Home/Chat/Settings tabs, a sectioned Settings form beside the list, a Claude-style chat with grouped tool rows and collapsed thoughts, and a clearer Home

## MODIFIED Requirements

### BOT-ui

Previously: create/edit/delete replaced the whole Bots view with dialogs; Chat showed every thought chunk and every tool message as its own card, dumping the JSON body when `content` was not a string.

Baseline:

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

Replacement:

````md
### BOT-ui

The system SHALL add a Bots segment beside Terminal and Editor and render: a bot list with agent, status, and Needs-you badge; a header with the bot's name, status, agent, model, effort, and usage and Home, Chat, and Settings tabs; Home with Needs-you/In progress/Planned/Closed groups, a status dot per item, and item actions hidden on a closed item; Chat in a centred column with the owner's messages in a filled block, streamed Markdown, consecutive thoughts collapsed into one Thinking row, one tool row per `toolCallId` with its latest title and status that expands to the text of its content (20 lines or 8 KiB before Show more, the raw body only when no text can be extracted), permission cards whose first allow option is the primary button, an empty-chat greeting with the bot's purpose, and a composer (Enter sends, Shift+Enter inserts a newline) with Send, Stop, and a queued indicator; a sectioned bot form, in the Settings tab when editing and in the main panel beside the list when creating, whose Model and Effort selects and permission-mode buttons come from `bot.agent.options`, with a Pause switch (edit only), extra arguments under an Advanced section that starts closed unless the bot has some, Save enabled only when a field changed, and a Danger zone whose delete confirmation asks with a checkbox whether to delete the home folder; and disable the segment with an explanation when `gokod` is older than 0.3.0.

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
- WHEN the owner selects Gemini in the new-bot form
- THEN the form shows the error, its hint, and Retry, and the bot can still be created with Agent default

#### Scenario: A tool call and its updates

- GIVEN a `tool_call` message and two `tool_call_update` messages with the same `toolCallId`, the last one `completed` with a text content block
- WHEN the owner opens Chat
- THEN one row shows the tool's title as completed, and expanding it shows the text instead of the JSON body

#### Scenario: Editing in Settings

- GIVEN a selected bot
- WHEN the owner opens the Settings tab and changes nothing
- THEN the bot list stays visible, the form shows the bot's saved values, and Save is disabled until a field changes

#### Scenario: Identifying a bot by its avatar

- GIVEN two bots use the same agent provider
- WHEN the owner opens a bot's Chat
- THEN the bot has the same generated avatar in its list row, header, and streamed and completed replies, using the first letter or number in its name and a color derived from its ID, and an incoming message from a listed bot uses that sender's avatar

Evidence: `apps/rune/src/bots.rs`, `apps/rune/src/bots/state.rs`, `apps/rune/src/bots/list.rs`, `apps/rune/src/bots/home.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/create.rs`, `apps/rune/src/view_tests.rs`, `apps/rune/src/chrome.rs`
````
