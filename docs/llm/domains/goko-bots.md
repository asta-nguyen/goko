# Goko bots

A bot is a named agent with a home folder, a purpose (`SOUL.md`), a memory
(`MEMORY.md` and `memory/`), a Home chat, and an item list. It runs on one of
the ACP agents configured in Settings, and acts as the owner. Home chat runs
in the bot's own home.
`gokod` owns the bot store, homes, and chat runtime; the app renders the Bots
view and never opens `bot.db`.

Settings can override the agent's built-in bot launch command. The new-bot
form and the bot's Settings tab probe the selected agent for available models,
effort levels, and permission modes. Chat shows the last reported context usage and cost. The
Codex ACP adapter offers daemon-side Ask and Full access only; Read only is
not offered with that adapter.

A bot turn can send another bot on the same daemon a `status`, `question`, or
`handoff` request with `gokoc bot send`; a question or handoff runs as a turn in
the target's Home chat and its final text comes back to the sender as a new turn.
The Home chat capability lives as long as the agent session and is re-armed for
each turn.

With `gokod` 0.4.0 or newer, **Project runs** lets the owner run a one-turn
coding task in a separate Git worktree. The owner selects a registered local
project and a base branch; the project currently open in the editor is not the
execution target. A worktree is not a sandbox. A project worker gets no bot
capability, and finishing a turn makes its work ready for review, not accepted.

With `gokod` 0.5.0 or newer, teams are listed above the bots in the Bots
sidebar. A team has any number of member bots, a lead (its PM role), optional Dev
and QA roles, team instructions, and a role line per member. The owner chats with
a team in threads: a post that mentions no one goes to the lead, `@Name` or `@all`
wakes the named members, and one owner post allows at most 12 member turns. Each
member turn runs in that bot's home with its saved permission mode, a fresh
session and no bot capability, and is bound to no repository. Code work starts
only from **Start task** in a thread, which runs the PM, Dev and QA pipeline
for a selected local Git project, base branch, task and check commands and shows
its questions, progress and review in that thread. Checks execute candidate code
on the host; worktrees do not sandbox it. Team file import starts no worker and
exports only the PM, Dev and QA roles.

## Requirements

### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's Home chat agent process starts, keep it in memory keyed to the bot, the chat, and the current turn, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, and allow it only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, resolving an empty `bot_id` from the capability and refusing another bot's id.

#### Scenario: A bot capability asks for items

- GIVEN a live capability for bot A
- WHEN `gokoc bot item list` sends `bot.item.list` with an empty `bot_id`
- THEN the daemon resolves bot A and returns its items

#### Scenario: A bot capability sends a request

- GIVEN a live capability for bot A's running turn
- WHEN `gokoc bot send --to B --type question --text "Ready?"` sends `bot.request.send`
- THEN the daemon records bot A as the sender and returns a receipt

#### Scenario: An owner connection asks for a bot request

- GIVEN an owner connection with the daemon token
- WHEN it sends `bot.request.send`
- THEN the daemon refuses with `invalid_argument`

#### Scenario: A revoked capability

- GIVEN a capability whose turn has ended and grace has passed
- WHEN it opens a connection
- THEN the handshake fails with `auth_failed`

#### Scenario: A later turn of the same session

- GIVEN a bot whose first turn ended more than 60 seconds ago and whose agent session is still open
- WHEN the owner sends another message and the agent runs `gokoc bot status` with the token from its environment
- THEN the daemon accepts it and reports the new turn id

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`

### BOT-chat

The system SHALL run one ACP turn at a time per chat, use the bot home for all Home chat turns, persist the user message before prompting, stream `agent_message_chunk` text as `bot.chat.delta`, persist tool calls, tool results, thoughts, and the final text, cap every message body at 1 MiB with a `truncated` marker, queue one owner send to a running Home chat and refuse a third owner send with `busy`, queue up to 16 bot requests to a Home chat in arrival order, run a request turn with its hidden request block and one marked user message, run an answer turn with its hidden answer block without appending a second user message, cancel with `session/cancel`, and close an idle session after 30 minutes without a turn or an open permission request.

#### Scenario: A streaming turn

- GIVEN an idle Home chat
- WHEN the owner sends "hello"
- THEN the daemon persists the user message, prompts the agent in the bot home, emits deltas, and persists the final assistant text when the turn ends

#### Scenario: A tool body over 1 MiB

- GIVEN an agent tool call whose body exceeds 1 MiB
- WHEN the turn persists it
- THEN the stored body carries `truncated: true` and the full output is not stored

#### Scenario: A queued send

- GIVEN a running Home chat turn
- WHEN the owner sends once more and then a third time
- THEN the second message waits and the third is refused with `busy`

#### Scenario: A queued bot request

- GIVEN a running turn in Coder 1's Home chat
- WHEN two bots each send a question
- THEN both requests wait in arrival order and run one after the other

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/request.rs`, `crates/app-core/src/acp.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`

### BOT-chat-file-links

The system SHALL make local `file:///` links in owner messages and bare or Markdown local file links in bot and team member replies clickable; activating one opens a read-only preview tab beside terminal tabs for a file in a registered project or worktree, without modifying Editor drafts. Links outside a registered checkout are refused with a notice, and worker reports remain inert text.

#### Scenario: Open a local file from chat

- GIVEN a registered project or listed worktree containing `docs/plan.md`
- WHEN the owner clicks `file:///work/project/docs/plan.md` in a bot or team chat
- THEN a read-only file tab opens beside terminal tabs, and the terminal session remains available

#### Scenario: Refuse an untrusted path

- GIVEN an explicit Markdown `file://` link with a remote host, or a local link outside registered checkouts
- WHEN the owner tries to open it from chat
- THEN Goko opens no file and shows a notice

#### Scenario: Untrusted worker report

- GIVEN a worker report containing `file:///work/project/docs/plan.md`
- WHEN the owner clicks the report text
- THEN it does not navigate or open a file

Evidence: `crates/rune-kit/src/markdown/autolink.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/file_preview.rs`, `apps/rune/src/view_tests.rs`

### BOT-cli

The system SHALL provide `gokoc` with `bot status`, `bot list`, `bot send`, `bot item add|list|show|set|comment`, and `bot memory list|forget`, requiring `GOKO_HOME` and `GOKO_BOT_CAPABILITY` (exit 2 otherwise), never starting a daemon, printing plain text by default and the daemon's result object with `--json` on the list and send commands, and exiting 0 on success, 1 on a daemon or domain error, and 2 on usage.

#### Scenario: Outside a bot turn

- GIVEN no `GOKO_BOT_CAPABILITY`
- WHEN `gokoc bot status` runs
- THEN it exits 2 with "run inside a Goko bot turn"

#### Scenario: Memory forget with several matches

- GIVEN `MEMORY.md` with two lines containing the fact
- WHEN `gokoc bot memory forget --fact` runs
- THEN it exits 1 and lists the candidate lines

#### Scenario: List and send

- GIVEN a bot turn with two bots on the daemon
- WHEN `gokoc bot list` and `gokoc bot send --to Coder-1 --type question --text "Ready?"` run
- THEN the list prints both names and the send prints a receipt with `queued` or `running`

#### Scenario: A refused send

- GIVEN a bot turn
- WHEN `gokoc bot send --to PM --type status --text "hi"` names the sender itself
- THEN it exits 1 and the error names the self-send refusal

Evidence: `crates/cli/src/main.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `crates/cli/tests/bots_cli.rs`, `crates/client/src/client.rs`

### BOT-home

The system SHALL create `GOKO_HOME/bots/<slug>/` with mode 0700 and seed `SOUL.md`, `MEMORY.md`, and `memory/` (files 0600 on Unix), deriving the slug from the name lowercased to `[a-z0-9-]`, suffixed `-2`, `-3` for a collision and `-bot` for a Windows device name, and refusing a name or purpose with a control character or line break.

#### Scenario: Two names that slugify the same

- GIVEN a bot named `Scout`
- WHEN a second bot named `Scout!` is created
- THEN its home is `GOKO_HOME/bots/scout-2/` and the first home is untouched

#### Scenario: An empty purpose

- GIVEN a bot created with no purpose
- WHEN its `SOUL.md` is read
- THEN it says "This bot has no purpose yet."

Evidence: `crates/bots/src/home.rs`, `crates/bots/src/service.rs`, `crates/bots/src/preamble.rs`

### BOT-items

The system SHALL store per-bot numbered items with `planned`, `in_progress`, `needs_you`, `waiting`, `done`, and `cancelled` statuses, an append-only event log of comments and status changes with the author (`bot` or `owner`), `closed_at` set on close and cleared on reopen, and the owner restricted to `done` and `cancelled`; `waiting` is reserved for Phase 2 automations.

#### Scenario: The owner closes an item

- GIVEN a bot item in `needs_you`
- WHEN the owner chooses Close in Home
- THEN the item is `done`, `closed_at` is set, and a status event names the owner

#### Scenario: The owner cannot start work

- GIVEN a bot item
- WHEN the owner tries to set `in_progress`
- THEN the daemon refuses with `invalid_argument`

Evidence: `crates/bots/src/item.rs`, `crates/bots/src/store.rs`, `crates/bots/src/service.rs`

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

### BOT-project-runs

The system SHALL let the owner start a single-turn project run for a bot by selecting a registered local Git project and base ref and submitting a brief and acceptance criteria; record the resolved base commit, request identity, and worker chat before creating a dedicated worktree; run the worker in that checkout without issuing a bot capability; show the target, status, and transcript; and retain the checkout and persisted output on failure, cancellation, or interruption without automatically resending work or accepting a result.

#### Scenario: Another project is open

- GIVEN project B is open in the editor and registered project A has a valid selected base
- WHEN the owner starts a run in A
- THEN the worker runs in a new worktree for A at the recorded base commit, and neither root checkout receives the task's edits

#### Scenario: The start request is repeated

- GIVEN a start request already has a persisted run
- WHEN the owner repeats its ID with identical inputs or changes the inputs under that ID
- THEN identical inputs return the saved run and changed inputs are refused, with no second worktree or prompt

#### Scenario: The daemon restarts before an outcome is known

- GIVEN a project run was preparing or had an active worker without a terminal journal entry
- WHEN the daemon restarts
- THEN the run is interrupted, its checkout if created and transcript remain available, and the worker prompt is not automatically resent

#### Scenario: The bot finishes

- GIVEN a worker receives its brief and finishes normally
- WHEN the owner opens the run
- THEN its status is ready for review and the owner can inspect the worktree, without an automatic commit, push, or merge by Goko

Evidence: `crates/bots/src/project_runs.rs`, `crates/bots/src/chat.rs`, `crates/app-core/src/worktrees.rs`, `crates/protocol/src/bot.rs`, `crates/daemon/tests/bots_ipc.rs`, `apps/rune/src/bots/project_runs.rs`, `apps/rune/src/view_tests.rs`

### BOT-request-ui

The system SHALL render a bot request, status, answer, or error line in the Chat tab from the message body's `bot_request` object, centred and muted, naming both bots and the purpose, labelling the request or answer text with the sending bot's name and "(bot)" instead of "You", and showing a failed answer in the danger colour.

#### Scenario: A request line

- GIVEN Coder 1 received a handoff from PM
- WHEN the owner opens Coder 1's Chat
- THEN a centred line says "PM asked Coder 1 (handoff)" and the request text is labelled "PM (bot)"

#### Scenario: An answer line

- GIVEN PM received Coder 1's answer to its question
- WHEN the owner opens PM's Chat
- THEN a centred line says "Coder 1 answered PM (question)" and the answer text is labelled "Coder 1 (bot)"

#### Scenario: A failed answer

- GIVEN Coder 1's turn failed while answering PM
- WHEN the owner opens PM's Chat
- THEN a centred line says "Coder 1 could not answer PM (question)" in the danger colour

Evidence: `apps/rune/src/bots/chat.rs`, `apps/rune/src/view_tests.rs`

### BOT-requests

The system SHALL let a bot turn send a `status`, `question`, or `handoff` request to another bot on the same daemon by name, identified by its capability, refusing a self-send, an unknown name, a paused target, an empty or over-64-KiB text, a depth above 3, a target queue of 16 requests, and a sender turn that is not running; write a `status` as a user message in the target's Home chat with no turn and no answer; run a `question` or `handoff` as a request turn whose final text is the answer, persist the request and answer in both chats with a `bot_request` body marker, start or queue an answer turn in the sender's chat, and never change the target's purpose, model, effort, permission mode, or paused flag.

#### Scenario: A handoff is answered

- GIVEN bots PM and Coder 1 on one daemon, both idle
- WHEN PM runs `gokoc bot send --to "Coder 1" --type handoff --text "Fix the failing test"`
- THEN Coder 1's Home chat shows the request, Coder 1 takes a turn, its final text appears in PM's Home chat, and PM takes an answer turn

#### Scenario: Status starts no turn

- GIVEN an idle bot Coder 1
- WHEN PM sends `--type status --text "CI is green"`
- THEN Coder 1's chat shows "PM told Coder 1" and no turn starts

#### Scenario: A busy target queues

- GIVEN Coder 1 is running a turn
- WHEN PM sends a question
- THEN the receipt says `queued`, the request waits in Coder 1's queue, and it runs after the current turn

#### Scenario: The depth limit

- GIVEN a bot turn at depth 3
- WHEN it sends any request
- THEN the daemon refuses it and the error names the depth limit

#### Scenario: A paused or deleted target

- GIVEN a request queued for Coder 1
- WHEN Coder 1 is paused before the request runs, or is deleted
- THEN the request fails and PM's chat gets an error answer

#### Scenario: The owner sees both sides

- GIVEN PM asked Coder 1 a question
- WHEN the owner opens either Home chat
- THEN the request line appears in Coder 1's chat and the answer line appears in PM's chat

#### Scenario: A restart

- GIVEN one queued and one running request when `gokod` stops
- WHEN it opens again
- THEN the running request fails with an error answer and the queued request runs for an unpaused target

Evidence: `crates/bots/src/request.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/bots/src/store.rs`, `crates/bots/src/schema.rs`, `crates/protocol/src/bot.rs`, `crates/daemon/src/server.rs`, `crates/cli/src/args.rs`, `crates/cli/src/commands.rs`, `apps/rune/src/bots/chat.rs`

### BOT-restart

The system SHALL keep `bot.db` and bot homes across app and daemon restarts, mark a Home chat turn that was running when the daemon stopped as `interrupted`, keep the user message while the partial assistant text is lost, start a new Home session on the next send, mark a running bot request `failed` with an error answer to its sender, and start the queued bot requests for unpaused targets whose Home chat is idle; a `bot.db` that cannot be opened leaves terminals working and `bot.*` returning `internal` with a hint.

#### Scenario: A daemon restart mid-turn

- GIVEN a turn was running when `gokod` stopped
- WHEN the daemon opens again and the app loads the chat
- THEN the journal ends with an `interrupted` turn and the next send starts a new session

#### Scenario: A restart with bot requests

- GIVEN one queued and one running bot request when `gokod` stops
- WHEN it opens again
- THEN the running request's sender gets an error answer and the queued request starts

#### Scenario: A corrupt database

- GIVEN a directory named `bot.db`
- WHEN `gokod` starts
- THEN `system.health` still answers and `bot.list` returns `internal` with a hint

Evidence: `crates/bots/src/chat.rs`, `crates/bots/src/service.rs`, `crates/daemon/src/main.rs`, `crates/daemon/tests/bots_ipc.rs`

### BOT-team-chat

The system SHALL let the owner create teams with any number of member bots, a lead, Dev and QA roles and team instructions, chat with a team in threads where an unaddressed post wakes only the lead and `@Name` or `@all` wakes the named members within a bounded number of member turns, and start the team's PM, Dev and QA run only from an explicit Start action in a thread that then shows the run's questions, progress and review in that thread.

#### Scenario: The owner asks the team something

- GIVEN a team of four bots whose lead is PM
- WHEN the owner posts a message without a mention
- THEN only the lead replies in the thread, and a reply that mentions `@QA` wakes QA for one turn

#### Scenario: Members keep mentioning each other

- GIVEN member replies keep mentioning other members
- WHEN twelve member turns have run for one owner post
- THEN no further member turn starts and the thread asks the owner to reply to continue

#### Scenario: The owner starts code work

- GIVEN a team with Dev and QA assigned and a confirmed test command for the project
- WHEN the owner presses Start on the thread's task card
- THEN a team run starts for that thread, a PM question is answered from the thread composer, and the thread shows the review card for the verified commit

#### Scenario: Chat alone never touches a repository

- GIVEN the owner and members discuss a code change in a thread
- WHEN no one presses Start
- THEN no worktree, check process or team run is created

Evidence: `crates/bots/src/team_chat.rs`, `crates/bots/src/team_presets.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `apps/rune/src/bots/team_chat.rs`

### BOT-team-presets

The system SHALL let the owner save multiple named PM, Dev and QA presets that can reuse local bots, start a run with a snapshot of a selected preset, and export one preset as versioned JSON containing only shareable configuration, with reviewed imports creating a new independent preset and three local bots without starting work or modifying existing bots.

#### Scenario: The same bots do two kinds of work

- GIVEN two presets use the same three bots with different role guidance
- WHEN the owner chooses one preset for a run and then edits that preset
- THEN the admitted run keeps its original roster and guidance, the second preset is unchanged, and the owner still supplies the project, base and check invocations for each run

#### Scenario: A teammate imports a preset

- GIVEN a valid team JSON file without device-specific commands, paths, credentials, permissions, or private history
- WHEN the receiver reviews the roles and confirms creation
- THEN Goko creates a new preset, three new bots with local defaults and empty Home chats, and no agent process or worktree

#### Scenario: Import cannot finish safely

- GIVEN a file has an unsupported format or forbidden field, or a reviewed name became occupied before confirmation
- WHEN the owner tries to import
- THEN Goko explains what must be fixed without overwriting or creating a partial team

#### Scenario: A bot is no longer available

- GIVEN a saved preset refers to a bot that was deleted
- WHEN the owner opens that preset or attempts to use it
- THEN the role is marked missing and the preset cannot start a run until the owner explicitly chooses its replacement

Evidence: `crates/bots/src/team_presets.rs`, `crates/bots/src/team_runs.rs`, `crates/daemon/tests/bot_team_presets_ipc.rs`, `crates/daemon/tests/bot_team_runs_ipc.rs`, `apps/rune/src/bots/team_presets.rs`, `apps/rune/src/bots/team_runs.rs`

### BOT-team-runs

The system SHALL let the owner start a durable one-project team run with PM, Dev and QA bots and approved check invocations; block Dev while PM needs an owner answer; obtain Dev's committed changes from Git; run the approved checks against the exact candidate in a separate detached checkout; require passing check evidence and a QA pass before owner review; and bind acceptance to the verified commit without pushing, merging, or replaying uncertain work.

#### Scenario: PM needs a product decision

- GIVEN the owner starts a team run without saying whether coupon discounts apply to shipping
- WHEN PM returns a valid clarification request
- THEN Goko records the question and starts no Dev work until the owner answers and PM produces a valid brief

#### Scenario: QA fails and Dev delivers a repair

- GIVEN one approved test fails on Dev's first commit
- WHEN the team repairs the change and Dev delivers a different commit
- THEN Goko preserves the failed result, verifies the new commit in a fresh detached checkout, and does not carry old evidence into the new attempt

#### Scenario: Proof is missing or stale

- GIVEN QA reports pass but check evidence is missing or failing, or the delivered branch moves before acceptance
- WHEN the owner opens the run or attempts to accept
- THEN the missing or failing evidence cannot make the run ready for review and the moved branch cannot be accepted using the earlier results

#### Scenario: The daemon restarts during an uncertain step

- GIVEN a stage launch was recorded but its final outcome was not
- WHEN the daemon restarts
- THEN the team run is interrupted, its worktrees, transcripts and recorded evidence remain, and Goko does not rerun that step automatically

#### Scenario: The owner accepts a verified candidate

- GIVEN the delivered commit is unchanged and every approved check exited zero for that SHA with a valid QA pass
- WHEN the owner accepts that exact candidate
- THEN Goko records acceptance and keeps its diff and evidence without pushing or merging

Evidence: `crates/bots/src/team_runs.rs`, `crates/bots/src/team_checks.rs`, `crates/app-core/src/worktrees.rs`, `crates/daemon/tests/bot_team_runs_ipc.rs`, `apps/rune/src/bots/team_runs.rs`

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

### BOT-usage

The system SHALL keep the latest ACP `usage_update` of each chat in memory, emit it as `bot.chat.usage` when it changes, return it with `bot.chat.open`, and show it in the Bots header as "<used> / <size> context" with the cost when the agent reports one.

#### Scenario: Claude reports usage

- GIVEN a Claude bot whose agent sends `usage_update` with `used` 15022, `size` 200000, and a USD cost of 0.03
- WHEN the owner looks at the Bots header
- THEN it shows "15k / 200k context · $0.03"

Evidence: `crates/bots/src/acp_driver.rs`, `crates/bots/src/chat.rs`, `crates/protocol/src/bot.rs`, `apps/rune/src/bots.rs`

## Sources

- `crates/bots/src/lib.rs`
- `crates/bots/src/store.rs`
- `crates/bots/src/schema.rs`
- `crates/bots/src/home.rs`
- `crates/bots/src/preamble.rs`
- `crates/bots/src/request.rs`
- `crates/bots/src/project_runs.rs`
- `crates/bots/src/team_runs.rs`
- `crates/bots/src/team_checks.rs`
- `crates/bots/src/team_presets.rs`
- `crates/bots/src/chat.rs`
- `crates/bots/src/acp_driver.rs`
- `crates/bots/src/launch.rs`
- `crates/bots/src/options.rs`
- `crates/bots/src/capability.rs`
- `crates/bots/src/item.rs`
- `crates/bots/src/service.rs`
- `crates/client/src/lib.rs`
- `crates/client/src/client.rs`
- `crates/cli/src/main.rs`
- `crates/cli/src/args.rs`
- `crates/cli/src/commands.rs`
- `crates/cli/tests/bots_cli.rs`
- `crates/protocol/src/bot.rs`
- `crates/app-core/src/acp.rs`
- `crates/app-core/src/lsp.rs`
- `crates/app-core/src/worktrees.rs`
- `crates/app-core/tests/fixtures/fake_acp_agent.py`
- `crates/daemon/src/auth.rs`
- `crates/daemon/src/server.rs`
- `crates/daemon/src/main.rs`
- `crates/daemon/tests/bots_ipc.rs`
- `crates/daemon/tests/bot_team_runs_ipc.rs`
- `crates/daemon/tests/bot_team_presets_ipc.rs`
- `apps/rune/src/bots.rs`
- `apps/rune/src/bots/state.rs`
- `apps/rune/src/bots/list.rs`
- `apps/rune/src/bots/home.rs`
- `apps/rune/src/bots/chat.rs`
- `apps/rune/src/bots/links.rs`
- `apps/rune/src/file_preview.rs`
- `apps/rune/src/bots/project_runs.rs`
- `apps/rune/src/bots/team_runs.rs`
- `apps/rune/src/bots/team_presets.rs`
- `apps/rune/src/bots/create.rs`
- `apps/rune/src/view_tests.rs`
- `apps/rune/src/chrome.rs`
- `crates/bots/src/team_chat.rs`
- `crates/daemon/tests/bot_team_chat_ipc.rs`
- `apps/rune/src/bots/team_chat.rs`
- `apps/rune/src/bots/team_chat_start.rs`
- `apps/rune/src/bots/team_form.rs`
- `apps/rune/src/editor/navigation.rs`
- `crates/rune-kit/src/markdown.rs`
- `crates/rune-kit/src/markdown/autolink.rs`
