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

With `gokod` 0.6.0 or newer, teams are listed above the bots in the Bots
sidebar. A team has any number of member bots, a lead (its PM role), optional Dev
and QA roles, team instructions, two worker settings and Worker defaults. The
owner chats with a team in threads: a post that mentions no one goes to the lead,
`@Name` or `@all` wakes the named members, and one owner post opens a work window
of 12 turns shared by member turns, lead wakes, worker starts, follow-ups, replies
and verifications; each task a worker completes gives the window back 4 turns, up
to 12, so a long job is bounded by its progress. The owner binds a thread to one registered project, base
branch and one to five approved test commands. With **Lead can run workers** on,
the lead starts member or ad-hoc workers in separate worktrees, reads their
reports and questions, steers them and asks Goko to run the approved checks on a
worker's exact commit; the owner answers worker permission prompts unless the
team also allows the lead, and accepts an unchanged clean commit. Goko never
pushes, merges or deletes a worktree, and checks execute on the host. Team file
import starts no worker and exports only the PM, Dev and QA roles. Imported
members get their slot's default role ("Lead and PM", "Developer", "QA") so the
team chat never lists them with no role. **Use starter team** on the New team
page opens the same review for a built-in team: Lead (also the PM), Dev and QA,
each with a purpose and role guidance, on the agent a new bot would get and with
that agent's usual default mode (Full access where offered), where a team file
gets read-only for PM and QA. The starter team also turns **Lead can run
workers** on; an imported team file leaves it off. Every bot, member, role and
switch stays editable.

With `gokod` 0.7.0 or newer, a bot's Settings can link up to 20 registered
local projects as skill sources for Home Chat. Discovery reads
`.agents/skills/`, falling back to `.claude/skills/` only when the first has
no valid skill, and admits only skill directories inside the registered root.
A link changes neither the chat working directory nor its permissions. The
built-in Claude adapter also receives a Goko-managed skill-only root through
`_meta.additionalRoots`; other adapters read the bounded index on demand.

With `gokod` 0.8.0 or newer, a team thread pins one registered project or
General at its first post. A draft follows the editor's project (not
Terminal's) until the owner picks one, and a registered project or worktree
that a path in the first message points into wins. The owner can turn the
thread's project skills off and on; Team Chat never falls back to a bot's
personal links. Set target needs only a project and a branch: it is prefilled
from a path in the owner's latest message, else the editor's project, and the
branch checked out in that exact folder or worktree. Checks are optional and
need the trust confirmation only when given. Until a worker has run, a target
may move the thread to another project; after that, and for a team run, the
target must name the thread's project.

## Requirements

### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's Home chat agent process starts, for a team lead's thread turn when its team lets the lead run workers, and for a worker's turn, keep it in memory keyed to the bot, the chat, the current turn and, for a lead or a worker, the thread and, for a worker, its dispatch, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, check it again on every request of a connection so one opened earlier is refused with `auth_failed` once the capability has expired or been forgotten, and allow a Home chat capability only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, a team lead capability only `bot.cli.status` and the lead's `bot.team_task.create`, `bot.team_task.list`, `bot.team_task.show`, `bot.team_task.update`, `bot.team_worker.start`, `bot.team_worker.follow_up`, `bot.team_worker.send`, `bot.team_worker.list`, `bot.team_worker.show`, `bot.team_worker.read`, `bot.team_worker.stop`, `bot.team_worker.abandon`, `bot.team_worker.reply`, `bot.team_worker.verify`, `bot.team_worker.approve`, `bot.team_worker.deny`, `bot.team_gate.create` and `bot.team_gate.resolve` requests for its own thread, and a worker capability only `bot.team_dispatch.done` and `bot.team_dispatch.ask` for its own dispatch, resolving an empty `bot_id` from the capability and refusing another bot's id.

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

#### Scenario: A team lead capability asks for something else

- GIVEN a live capability for a team lead's turn in thread T
- WHEN `gokoc` sends `bot.request.send`, `bot.item.add`, or a worker request for another thread
- THEN the daemon refuses the request

#### Scenario: A worker capability asks for something else

- GIVEN a live capability for a worker's turn
- WHEN `gokoc` sends anything but `bot.team_dispatch.done` or `bot.team_dispatch.ask` for its own dispatch
- THEN the daemon refuses the request

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`

### BOT-chat

The system SHALL run one ACP turn at a time per chat, use the bot home for all Home chat turns, persist the user message before prompting, stream `agent_message_chunk` text as `bot.chat.delta`, persist tool calls, tool results, thoughts, and the final text, cap every message body at 512 KiB with a `truncated` marker so one message always fits a protocol frame, return a chat history page of at most 512 KiB of bodies and report the rest as older pages, give every turn 90 s to start its agent and 30 s to configure it, queue one owner send to a running Home chat and refuse a third owner send with `busy`, queue up to 16 bot requests to a Home chat in arrival order, run a request turn with its hidden request block and one marked user message, run an answer turn with its hidden answer block without appending a second user message, cancel with `session/cancel` and end the turn as `cancelled` after 30 s if the agent never confirms, and close an idle session after 30 minutes without a turn or an open permission request.

#### Scenario: A streaming turn

- GIVEN an idle Home chat
- WHEN the owner sends "hello"
- THEN the daemon persists the user message, prompts the agent in the bot home, emits deltas, and persists the final assistant text when the turn ends

#### Scenario: A tool body over 512 KiB

- GIVEN an agent tool call whose body exceeds 512 KiB
- WHEN the turn persists it
- THEN the stored body carries `truncated: true` and the full output is not stored

#### Scenario: An agent that never answers

- GIVEN a Home chat turn whose agent ignores `session/cancel`
- WHEN the owner cancels
- THEN the turn ends as `cancelled` within 30 s, the agent process is stopped, and a queued message runs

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

### BOT-project-skills

The system SHALL let the owner preview and link registered projects for Home Chat, default Team Chat to the skills of its own fixed project with a per-thread opt-out, and supply code workers with skills only from their assigned checkouts, without granting permissions through skill settings.

#### Scenario: A live Home Chat session already has the skills index

- GIVEN a Home Chat whose agent session stayed open after its last turn
- WHEN the owner sends another message and the skills index is unchanged
- THEN the prompt carries only the message; the index is sent again on a new session, when it changes, or after the agent's reported context shrinks, as it does when the agent compacts its history

#### Scenario: A bot has a personal link

- GIVEN a bot whose owner linked a project in its Skills settings
- WHEN the bot runs in Home Chat or answers in a General Team Chat thread
- THEN the personal skills are available in Home Chat only, and neither turn changes its working directory or gains a capability from the link

#### Scenario: A team starts a thread from a project

- GIVEN Project A is available in the active editor workspace and the team can be reused across projects
- WHEN the owner starts a draft and sends the first message with Project A displayed and skills enabled
- THEN the thread is pinned to A and the first lead turn and later member turns receive only A's project skills without configuring each bot or authorizing code

#### Scenario: The editor moves to another project

- GIVEN the owner is chatting in a thread pinned to Project A
- WHEN the editor moves to Project B and the owner starts a separate thread for B
- THEN the original thread keeps A's identity and history, the new thread gets B's skills only, and a linked code task for B cannot be set on the original thread

#### Scenario: Set target picks the folder the owner means

- GIVEN a thread whose owner message names a path inside a linked worktree of Project A, while the editor shows Project B
- WHEN the owner presses Set target
- THEN the sheet shows Project A and the branch checked out in that worktree, warns when that worktree has uncommitted changes that workers will not get, and saves with no checks and no trust confirmation

#### Scenario: A target moves a thread only before workers ran

- GIVEN a thread pinned to Project A
- WHEN the owner sets a target in Project B before any worker ran, and later tries to move it back after a worker ran
- THEN the first target moves the thread to B, and the second is refused

#### Scenario: Project skills are disabled or the source goes away

- GIVEN a project thread was offered project skills
- WHEN the owner turns skills off or the project becomes unavailable
- THEN new turns no longer receive that skill source or fall back to another project, and the thread keeps its identity and chat history

#### Scenario: A lead names a skill for code work

- GIVEN a lead using a thread skill and a worker assigned to a checkout
- WHEN the worker receives a brief naming the skill
- THEN its skill index comes only from the assigned checkout, and the worker is told to report the skill missing rather than use a copy from another checkout

Evidence: `crates/bots/src/project_skills.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/team_chat.rs`, `crates/bots/src/team_runs.rs`, `crates/daemon/tests/bot_skill_projects_ipc.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `apps/rune/src/bots/project_skills.rs`, `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_thread_project.rs`, `apps/rune/src/view_tests.rs`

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

The system SHALL keep `bot.db` and bot homes across app and daemon restarts, mark a Home chat turn that was running when the daemon stopped as `interrupted`, keep the user message while the partial assistant text is lost, keep an owner message that was still queued as a user message followed by an `interrupted` turn, start a new Home session on the next send, mark a running bot request `failed` with an error answer to its sender, and start the queued bot requests for unpaused targets whose Home chat is idle; a `bot.db` that cannot be opened leaves terminals working and `bot.*` returning `internal` with a hint.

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

The system SHALL let the owner create teams with any number of member bots, a lead, Dev and QA roles, team instructions and two settings, Lead can run workers and Lead can answer worker permission prompts, both off by default, and Worker defaults (agent, model, effort and permission mode, prefilled with Full access), chat with a team in threads where an unaddressed post wakes only the lead and `@Name` or `@all` wakes the named members within a bounded number of member turns, and bind a thread to one registered project, base branch and owner-approved test commands, with the lead able to run workers only when the first setting is on and the thread is bound.

#### Scenario: The owner asks the team something

- GIVEN a team of four bots whose lead is PM
- WHEN the owner posts a message without a mention
- THEN only the lead replies in the thread, and a reply that mentions `@QA` wakes QA for one turn

#### Scenario: Members keep mentioning each other

- GIVEN member replies keep mentioning other members
- WHEN twelve member turns have run for one owner post
- THEN no further member turn starts and the thread asks the owner to reply to continue

#### Scenario: A member answers again in the same thread

- GIVEN a member whose last turn in a thread ended well less than 10 minutes ago
- WHEN a new post wakes it and the team, its instructions, the thread's skills and the member's scope are unchanged
- THEN the same agent session gets only the posts after its own last reply, and for the lead its current task and worker state; after a failed or stopped turn, an idle close, a daemon restart or any such change, the member starts a new session with the full prompt

#### Scenario: A member reply runs past 64 KiB

- GIVEN a member whose reply keeps streaming past 64 KiB
- WHEN the turn ends
- THEN the post keeps the first part of the reply ending with "(reply cut at 64 KiB)", is marked done, and mentions in the kept part still wake their members

#### Scenario: The lead cannot run workers yet

- GIVEN a team whose Lead can run workers setting is off, or a thread with no bound project
- WHEN the lead replies to a request for a code change
- THEN the lead has no capability, and no worktree, worker or check process is created

#### Scenario: A member's context fills up

- GIVEN a member or worker agent reports how much of its context it uses
- WHEN the owner reads the thread or a worker card, even after the agent closed or the daemon restarted
- THEN each member reply shows the percentage its context had when that reply finished and each worker card shows its latest one, both in the warning color with "compacting soon" from 80% of the point where the agent compacts on its own (the smaller of its window and about 367K tokens, Claude Code's default on 1M-token models), with no cost; and when a kept member's reported context drops because the agent compacted, its next turn gets the full prompt instead of only the new posts

#### Scenario: A member has its own instructions

- GIVEN the owner opens the team settings, where each member's Instructions box starts with the app's default for that member (the lead's default for the lead)
- WHEN the owner edits one member's instructions and saves
- THEN only that member's prompt carries the edited text in place of the default, the member list, thread framing, [owner] rule and lead worker facts stay fixed, text equal to the default is saved empty so it keeps following the default, Reset to default brings the default back, the text is capped at 4 KiB, and a team file carries any edited text per role, so an import or the starter team review (where it starts folded on the default) keeps it while older files without it import with the defaults

#### Scenario: A request needs code changes

- GIVEN the owner asks the lead for a code change
- WHEN the lead answers
- THEN its prompt tells it to run the work through its workers, or to ask the owner to turn on Lead can run workers or press Set target, and that there is no Start button

#### Scenario: The owner binds a thread

- GIVEN the setting is on and the owner saves a project, base branch and test command with the trust confirmation
- WHEN the lead takes its next turn in that thread
- THEN it receives a capability limited to that thread and a list of its tasks, workers and the members it can start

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

#### Scenario: The owner starts from the starter team

- GIVEN the owner has no team yet
- WHEN they choose Use starter team, review the names and agents, and confirm
- THEN Goko creates a preset and three new bots using the reviewed names and agents, with their purposes, guidance and member roles, each with its agent's default mode and Lead can run workers on, and the owner can rename, reconfigure or remove any of them afterwards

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

### BOT-team-tasks

The system SHALL let the lead of an enabled and bound thread keep tasks with dependencies that become ready only when every dependency is completed and no gate is open, complete a task only from the single done report of the worker dispatched on it, fail a dispatch that ends without a report and fail the task after three failed dispatches, relay a worker's question to the lead and its answer back as the worker's next turn, and let the lead or the owner resolve a gate that blocks a task.

#### Scenario: A dependent task waits

- GIVEN task T2 depends on task T1
- WHEN T1 is not yet completed
- THEN T2 is pending and cannot be dispatched, and it becomes ready once T1 completes

#### Scenario: A worker reports

- GIVEN a worker dispatched on a task
- WHEN it sends done with outcome succeeded
- THEN the task is completed, a repeated done returns the first receipt, and Goko's observed commit state never changes the outcome

#### Scenario: A worker ends without a report

- GIVEN a worker turn ends normally with no done report and no pending question
- WHEN Goko settles the dispatch
- THEN the worker first gets one reminder turn in the same chat and worktree, and only if that turn also ends without a report or a pending question does the dispatch fail as ended without reporting, the task return to ready, and the task fail after three failed dispatches

#### Scenario: A worker goes silent

- GIVEN a worker turn is running and its chat records no new message for 10 minutes, not counting time waiting on a gate, a question, or a permission
- WHEN Goko checks the worker
- THEN it posts one note in the thread and wakes the lead, the turn keeps running, and a later note comes only after new activity and another silence

#### Scenario: A worker asks the lead

- GIVEN a worker sends a question and ends its turn
- WHEN the lead replies
- THEN the dispatch stays waiting until the reply, and the reply is delivered as the worker's next turn

#### Scenario: A gate blocks a task

- GIVEN the lead creates a gate on a task
- WHEN the lead or the owner resolves it
- THEN the task stays blocked until the first resolution, and an owner resolution wakes the lead

Evidence: `crates/bots/src/team_tasks.rs`, `crates/bots/src/team_workers.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/team_chat.rs`

### BOT-team-workers

The system SHALL let a team lead whose thread is enabled and bound start workers, either team member bots or ad-hoc workers of an agent with a launch spec that need no bot created first, in separate worktrees and branches of the bound project, report each worker's own outcome with Goko-observed commit state in the thread, wake the lead, steer a worker with follow-up messages including a queued message for a running worker, mark a worker stopped only when its stop is observed, run only the owner-approved test commands against a worker's exact clean commit, ask the owner for every worker permission prompt unless the owner lets the lead answer, and record owner acceptance only for an unchanged clean commit, without pushing, merging or replaying uncertain work.

#### Scenario: The lead starts a worker

- GIVEN an enabled team, a bound thread, a ready task and an idle member
- WHEN the lead runs `gokoc team worker start --member Dev --task T1`
- THEN Goko returns worker and task IDs at once, creates a worktree and branch from the pinned base commit, runs Dev there, and posts Dev's report with the observed commit and wakes the lead when Dev reports

#### Scenario: A worker cannot be started

- GIVEN the member is the lead, busy or paused, the agent has no launch spec or does not offer the model, both or neither of member and agent are named, the task is not ready, or four workers are already active
- WHEN the lead tries to start it
- THEN Goko refuses with a reason and creates no worktree

#### Scenario: The lead starts an ad-hoc worker

- GIVEN an enabled team, a bound thread, a ready task and Worker defaults that name an agent with a launch spec
- WHEN the lead runs `gokoc team worker start --agent devin --task T1` and does not name a permission mode
- THEN Goko starts the worker with the default model, effort and permission mode without creating a bot the owner sees, a Full access worker asks no permission, and the lead cannot raise or lower the mode

#### Scenario: A finished ad-hoc worker is cleaned up

- GIVEN an ad-hoc worker that is done, failed, stopped or abandoned and has no turn running
- WHEN its dispatch settles, or the daemon starts
- THEN Goko removes the hidden bot's home folder under the bots folder, keeps the hidden bot record and its chat so the worker card and transcript still open, and leaves member bot homes alone; the removal waits for any follow-up being started, so it never deletes a folder a new turn is using

#### Scenario: A cleaned-up ad-hoc worker gets a follow-up

- GIVEN a done, failed or stopped ad-hoc worker whose home folder was removed
- WHEN the lead sends it a follow-up
- THEN Goko seeds a fresh home folder before the turn starts, and the worker continues in its old chat

#### Scenario: The lead steers a running worker

- GIVEN a worker whose turn is running
- WHEN the lead sends a follow-up message
- THEN Goko queues it and delivers it as the next turn when the current turn ends, refuses a second message until then, and refuses any follow-up for an interrupted worker

#### Scenario: A stop cannot be confirmed

- GIVEN the owner or the lead stops a running worker
- WHEN neither the end of its turn nor the exit of its process is observed within thirty seconds
- THEN the worker is Interrupted with a note that the stop could not be confirmed, its worktree is kept, and it is not reported as Failed or retried automatically

#### Scenario: Checks run on the exact commit

- GIVEN a worker with a clean worktree and a commit beyond its base
- WHEN the lead or the owner asks for verification
- THEN Goko runs only the saved commands in a detached checkout of that commit, records the result for that commit, and refuses a dirty or uncommitted worker

#### Scenario: A worker asks permission

- GIVEN a running worker whose agent asks to run a command
- WHEN the request arrives
- THEN the owner sees an Allow and Deny card in the thread, the lead can answer only when the owner enabled that setting and the first answer wins, and waiting does not count toward the worker's time limit

#### Scenario: The daemon restarts during a worker turn

- GIVEN a worker turn was running without a saved report
- WHEN the daemon restarts
- THEN the worker is interrupted, its worktree and transcript remain, and Goko does not rerun the turn or wake the lead

#### Scenario: The commit moves before acceptance

- GIVEN the owner reviewed a worker's commit
- WHEN the worker's HEAD changes or its worktree becomes dirty before the owner accepts
- THEN Goko refuses the acceptance for the earlier commit

Evidence: `crates/bots/src/team_workers.rs`, `crates/bots/src/team_checks.rs`, `crates/cli/src/commands.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/team_chat.rs`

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
- `crates/bots/src/project_skills.rs`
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
- `crates/protocol/src/message.rs`
- `crates/protocol/src/team.rs`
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
- `crates/bots/src/team_tasks.rs`
- `crates/bots/src/team_workers.rs`
- `crates/bots/src/team_dispatch.rs`
- `crates/daemon/tests/bot_team_workers_ipc.rs`
- `crates/daemon/tests/bot_team_chat_ipc.rs`
- `crates/daemon/tests/bot_skill_projects_ipc.rs`
- `apps/rune/src/bots/team_chat.rs`
- `apps/rune/src/bots/team_chat_start.rs`
- `apps/rune/src/bots/team_thread_project.rs`
- `apps/rune/src/bots/project_skills.rs`
- `apps/rune/src/bots/team_chat/workers.rs`
- `apps/rune/src/bots/team_form.rs`
- `apps/rune/src/editor/navigation.rs`
- `crates/rune-kit/src/markdown.rs`
- `crates/rune-kit/src/markdown/autolink.rs`
