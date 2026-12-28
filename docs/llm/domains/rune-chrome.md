# Rune chrome

The `goko-rune` app renders the Goko header, project sidebar, workspace tabs,
terminal panes, session controls, Settings, and the Bots view (see [Goko bots](goko-bots.md)). Terminal tabs and panes attach to
daemon sessions, joined with stored app metadata; read-only file preview tabs
are ephemeral and separate from those sessions. The sidebar lists
registered projects and worktrees from the app backend; checkout selection
passes through the editor's draft guard. See [Rune editor](rune-editor.md)
for project, Git, file and ACP work in the Editor view.

A tab's Hand off reads only the source pane's own saved conversation, in the
profile its launch used: Claude `projects/*/<id>.jsonl` (the chain to the last
message), the uncompressed Codex rollout `sessions/YYYY/MM/DD/rollout-*-<id>.jsonl`,
Devin's `devin/cli/sessions.db` main chain, OpenCode's `opencode/opencode.db`
`session` text parts, and Antigravity's `brain/<id>/.system_generated/logs/transcript.jsonl`.
Only visible user and assistant text is kept, with no tool, reasoning or
injected context. A running pane is sampled for its PID-linked conversation; an
exited pane has only its launch ID (Goko's Claude launches record one).

## Requirements

### RNC-agent-handoff

The system SHALL let the user hand off the focused pane of a registered project's Claude Code, Codex, Devin, OpenCode, or Antigravity preset tab to any installed preset agent and one of its supported accounts, opening a new tab in the source checkout without changing the original pane, its history, or the active account for future launches.

#### Scenario: local history available after quota runs out

- GIVEN the focused preset pane has an attributable local saved conversation, even if its account cannot answer
- WHEN the user chooses Hand off to, reviews the bounded text, and chooses Open & Copy Context
- THEN the requested destination starts a fresh session with its own account and the recorded checkout, the approved text is copied only after the new session is created, and no source model call, prompt submission, or terminal input occurs

#### Scenario: long conversation

- GIVEN the saved conversation does not fit in 16 KiB
- WHEN the handoff review opens
- THEN it keeps the first user message and the newest messages, says how many earlier messages were omitted, and disables opening while the user's edits exceed 16 KiB

#### Scenario: missing or unverifiable history

- GIVEN the exact provider conversation cannot be attributed or read, including an exited non-Claude pane started without a conversation ID
- WHEN the handoff review opens
- THEN it says there is no verified conversation text, offers an explicit conversation ID where the provider can verify it, and allows the user to proceed with checkout information and their own notes without including another chat

#### Scenario: explicit native Claude fork

- GIVEN the source and destination are Claude Code on macOS or Linux, the source transcript is verified, and the destination profile shares the source's Claude `projects` folder
- WHEN the user explicitly chooses to fork the full saved conversation instead of copying an excerpt
- THEN the new Claude tab uses the destination profile, original checkout, `--resume` with the source conversation ID, `--fork-session` and a fresh conversation ID, and nothing is copied

#### Scenario: fork unavailable

- GIVEN the destination Claude profile does not share the source's `projects` folder
- WHEN the user opens the destination picker
- THEN the fork option is not offered and the dialog says why, while the context handoff remains available

#### Scenario: cancellation, invalid target or failed launch

- GIVEN the user dismisses a pending review before launch, the source pane, checkout or selected destination is no longer valid, or the new session fails to start
- WHEN the worker or daemon finishes resolving the handoff
- THEN no new tab opens, nothing is copied, the review stays available after a failure, and an invalid target is explained without trying a different account

#### Scenario: account availability follows the preset

- GIVEN a destination that does not support named accounts in Goko, or a Windows host
- WHEN the user opens the destination picker
- THEN it offers only the destination's ambient Default and does not advertise unsupported account selection

Evidence: `apps/rune/src/handoff.rs`, `apps/rune/src/tab_debug.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/handoff.rs`, `crates/app-core/src/accounts.rs`, `crates/app-core/src/agents.rs`, `crates/app-core/src/session_debug.rs`

### RNC-agent-resume

The system SHALL capture the exact active conversation when stopping a Codex, Devin, OpenCode, or Antigravity preset pane, and offer Resume in that pane to reopen only that verified conversation with its original profile and checkout.

#### Scenario: stop and resume a verified conversation

- GIVEN an agent preset pane exposes its active conversation and the conversation is saved in the original profile and checkout
- WHEN the user presses Stop and then Resume
- THEN the replacement PTY resumes that exact ID without changing the pane, tab, split layout, or workspace

#### Scenario: the original conversation cannot be verified

- GIVEN the identity is missing, stale, ambiguous, or no longer verifies against the original profile and checkout
- WHEN the user presses Stop and then Resume
- THEN Stop still ends the process, and Resume keeps the stopped pane and shows why it cannot reopen rather than guessing an ID or opening a new conversation

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/agents.rs`, `crates/app-core/src/session_debug.rs`, `crates/app-core/src/handoff.rs`

### RNC-alt-shortcuts

The system SHALL bind `⌥1`–`⌥9` to the Nth visible tab, `⌥←`/`⌥→` to the previous/next visible tab wrapping around, and `⌥↑`/`⌥↓` to walk the sidebar's actionable rows in render order — projects and their root checkouts, session rows, worktree groups and worktree checkouts, and Unassigned — highlighting the landed row and running the same action its press runs, in the Terminal view only and under the same owned-input rules as the `⌘` shortcuts, leaving the chord to the terminal when its target does not exist.

#### Scenario: switch tab by number

- GIVEN two open tabs in the Terminal view
- WHEN `⌥2` is pressed
- THEN the second tab is active, and `⌥9` does nothing

#### Scenario: walk the sidebar rows

- GIVEN a project with sessions and worktrees plus a second project
- WHEN `⌥↓` is pressed repeatedly
- THEN the cursor highlights each row in turn — project, sessions, the worktree group toggle, worktree checkouts — and landing on a row performs its click action (checkout selection through the draft guard, session focus, group toggle)

#### Scenario: nothing to cycle

- GIVEN a single open tab and an empty sidebar
- WHEN `⌥←` or `⌥↓` is pressed
- THEN no tab switch or row action happens and the chord reaches the shell

Evidence: `apps/rune/src/main.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/panes.rs`

### RNC-app-shortcuts

The system SHALL bind `⌘T` to a new shell tab, `⌘1`–`⌘9` to the Nth visible tab in the Terminal view, and `⌘,` to the Settings toggle through the draft guard, ignoring them while the sidebar prompt, a removal confirmation, a sidebar or editor menu or picker, the draft guard, quick-open, or a terminal input-method composition owns input and for any chord that adds Shift or Option, leaving `⌘W` as window close.

#### Scenario: switch tab by number

- GIVEN two open tabs in the Terminal view
- WHEN `⌘2` is pressed
- THEN the second tab is active, and `⌘9` does nothing

#### Scenario: shortcut blocked by a confirmation

- GIVEN a removal confirmation is open
- WHEN `⌘T` is pressed
- THEN no session starts

Evidence: `apps/rune/src/main.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/chrome.rs`

### RNC-chat-file-links

The system SHALL open a local `file:///` link in a bot or team chat message as a read-only file preview tab only for a regular file that, after resolving symbolic links, is still inside a registered project checkout or one of its worktrees, open `http(s)` and `mailto` links externally, and refuse a `file://` link naming another host, a missing file, a file outside every registered checkout, or a symbolic link that leaves its checkout, with a notice.

#### Scenario: Open a file link from a chat

- GIVEN a registered project and a chat message containing `file:///<project>/src/main.rs`
- WHEN the owner clicks the link
- THEN a read-only preview tab opens for that file beside the terminal tabs, and the owner's Editor draft is unchanged

#### Scenario: Open a link into a worktree

- GIVEN a registered project with a worktree and a chat link to a file in that worktree
- WHEN the owner clicks the link
- THEN the preview opens and its Open in Editor action targets the worktree checkout

#### Scenario: Refuse a link outside the registered projects

- GIVEN a chat link to a file outside every registered checkout, or to a symbolic link inside one that points outside it
- WHEN the owner clicks the link
- THEN no preview opens and a notice says file links open only inside an added project

#### Scenario: Refuse a remote host

- GIVEN a chat message with `file://host/private.txt`
- WHEN the owner clicks the link
- THEN nothing opens and a notice says the link is not a local path

Evidence: `apps/rune/src/bots/links.rs`, `apps/rune/src/file_preview.rs`, `crates/rune-kit/src/markdown/autolink.rs`, `apps/rune/src/view_tests.rs`

### RNC-claude-resume

The system SHALL offer Resume for an ended Claude preset pane, verifying its recorded conversation in the original account and checkout before starting a new PTY with `claude --resume <id>` in that same pane, without opening a tab or falling back to another conversation.

#### Scenario: stop and continue the same Claude conversation

- GIVEN a Claude preset pane has a saved conversation and its terminal process has ended
- WHEN the user presses Resume in the terminal controls
- THEN the original account and checkout are used to resume that conversation, the pane, tab and split layout stay in place, and the old PTY is retired

#### Scenario: resume is unavailable

- GIVEN the pane's recorded conversation is missing, cannot be verified, or its replacement PTY cannot start
- WHEN the user presses Resume
- THEN the pane keeps its stopped session and shows the reason without opening a fresh conversation

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/sessions.rs`, `crates/app-core/src/handoff.rs`, `crates/app-core/src/handoff/tests.rs`

### RNC-controls-bar

The system SHALL render the controls strip only in the Terminal view while a
daemon session is selected. It shows the breadcrumb from `SessionInfo` and
stored `SessionMeta`, the state badge (an activity spinner while the session
works), elapsed time, and Close pane beside Stop (Resume for an ended Claude,
Codex, Devin, OpenCode, or Antigravity preset pane). Stop is disabled when the
state is not controllable or the daemon is disconnected.

#### Scenario: session selected in Terminal view

- GIVEN `view` is `Terminal` and `selected_session` names a live `SessionView`
- WHEN the view renders
- THEN the strip shows the breadcrumb, badge, elapsed, and both buttons

#### Scenario: no strip in Editor or without a session

- GIVEN `view` is `Editor`, or `selected_session` is `None`
- WHEN the view renders
- THEN the controls strip renders nothing

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/main.rs`

### RNC-devin-accounts

On macOS and Linux, the system SHALL add a Devin account list alongside the Claude and Codex lists in Settings > Accounts, with an implicit Default and named accounts stored by name and dedicated data-root folder; named sessions and sign-in use that folder's isolated Devin data and configuration, while Default keeps the CLI's ambient login.

#### Scenario: add or sign in

- GIVEN the Devin binary is available
- WHEN a dedicated folder is registered or Sign in is pressed on its named row
- THEN a Devin sign-in terminal opens with `XDG_DATA_HOME` set to that folder, `XDG_CONFIG_HOME` set to its `config` subfolder, and no inherited `WINDSURF_API_KEY`

#### Scenario: unsafe or missing folder

- GIVEN a Devin profile folder is missing at launch, or the proposed or selected profile aliases another login location
- WHEN Goko validates the add, sign-in, or launch
- THEN Goko reports an error rather than falling through to another account

#### Scenario: remove the active account

- GIVEN a named Devin account is active
- WHEN its registration is removed
- THEN Default becomes active for future launches and the removed profile's files remain untouched

#### Scenario: Windows

- GIVEN Goko runs on Windows
- WHEN a user opens Settings > Accounts or starts the Devin preset
- THEN no named Devin controls are offered and the preset continues to use the ambient login

Evidence: `crates/app-core/src/accounts.rs`, `crates/app-core/src/agents.rs`, `apps/rune/src/settings.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/main.rs`

### RNC-done-sound

The system SHALL play a notification sound when a session's activity becomes done or the session ends (exited or failed), but only while the app window is unfocused and the `goko.sound_done` setting is enabled; the sound is the system "Blow" (`Blow.aiff`, or `Breeze.aiff` where Apple renamed it) through `afplay` on macOS, a synthesized tone through the first available player elsewhere, and silence when no player exists.

#### Scenario: agent turn finishes while unfocused

- GIVEN the app window is unfocused and the sound setting is on
- WHEN a running session's activity transitions to done
- THEN the done sound plays once

#### Scenario: focused window stays silent

- GIVEN the app window is focused
- WHEN a session's activity becomes done or the session ends
- THEN no sound plays

#### Scenario: setting disabled

- GIVEN `goko.sound_done` is off
- WHEN a session's activity becomes done or the session ends while unfocused
- THEN no sound plays

Evidence: `apps/rune/src/sound.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/settings.rs`

### RNC-empty-terminal-actions

The system SHALL show, in the Terminal view with no open tab, one start button per available agent plus Shell for the active editor checkout (else the first project visible in the selected workspace), or an Add Project button when the selected workspace has no project, with the buttons disabled and a reason shown while the daemon is disconnected.

#### Scenario: first launch with projects

- GIVEN no open tab, two available agents, and a registered project
- WHEN the Terminal view renders
- THEN it shows a button for each agent and Shell

#### Scenario: no projects

- GIVEN no open tab and an empty selected workspace
- WHEN the Terminal view renders
- THEN it shows only Add Project

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/sessions.rs`

### RNC-file-preview

The system SHALL open a read-only file tab, on its own row under the terminal and agent tabs, when a `file:///` URI, or a file path without a line suffix, is clicked in terminal output — showing numbered selectable text (read on the backend worker, cut at 1 MiB with a notice) or the image, video or audio the Editor's media pane shows, for any regular file on disk including one outside every registered project — keeping terminal sessions, Editor drafts and Editor tabs untouched, raising no draft guard to open, select or close a tab from the Terminal or another preview (leaving the Editor for a preview still asks about an unsaved draft), keeping each file tab with the project (or the workspace's loose terminals) whose view opened it and showing only the shown project's row, holding at most eight tabs per project (a ninth closes the one shown longest ago), re-reading a shown project's files when they change on disk and when a tab is picked, marking a tab whose file changed since it was last shown, offering File and Changes (the file against `HEAD`, with change bars beside the line numbers) for a text file in a registered Git checkout, and offering Open in Editor and Copy Relative Path only for a file inside a registered project root or listed worktree.

#### Scenario: Click a path outside any project

- GIVEN a terminal row showing `/tmp/dbp/rev3/notes.txt`, a file in no registered project
- WHEN the user clicks the path
- THEN a preview tab named `notes.txt` opens beside the terminal tab and shows the file's numbered lines, the Terminal segment stays selected, and the terminal session keeps running

#### Scenario: Click a file URI

- GIVEN a terminal row showing `file:///work/docs/plan%20a.md`
- WHEN the user clicks it
- THEN `/work/docs/plan a.md` opens as a preview tab; a missing file shows a notice and opens nothing, and `file://host/…` is not a link

#### Scenario: Image

- GIVEN a terminal row showing the path of a PNG or JPEG
- WHEN the user clicks it
- THEN the tab shows the image and no text read is issued

#### Scenario: A draft stays put

- GIVEN the Editor holds an unsaved draft and the Terminal is showing
- WHEN a preview tab is opened, selected, or closed
- THEN no Save, Discard or Cancel dialog appears and the draft stays unchanged

#### Scenario: Tab limit and close

- GIVEN eight preview tabs of one project are open
- WHEN a ninth distinct file is clicked, or the only open preview is closed
- THEN the tab shown longest ago closes and the new one opens, or the terminal view returns

#### Scenario: Tabs follow the project

- GIVEN project A has a file tab open and project B has another
- WHEN Terminal shows project B, then project A again
- THEN only B's file is on the file row, then only A's, and A's shown file comes back; Close all closes only the shown project's file tabs

#### Scenario: A file changes on disk

- GIVEN a file tab of a file an agent then rewrites
- WHEN the window is focused and a few seconds pass, or the tab is picked
- THEN the tab shows the new text; if it was not being looked at, a dot marks it until it is shown

#### Scenario: Changes against HEAD

- GIVEN a tracked text file in a registered Git checkout that differs from `HEAD`
- WHEN its tab opens
- THEN it shows Changes (the diff against `HEAD` with added and removed counts), File shows the text with bars for added, modified and removed lines, and the user's pick holds across re-reads

#### Scenario: File menu

- GIVEN a preview tab of a file inside a registered project and one outside every project
- WHEN each tab's menu opens
- THEN both offer Reveal in Finder and Copy Path, only the first offers Open in Editor and Copy Relative Path, and text tabs add Word Wrap

Evidence: `apps/rune/src/file_preview.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/term.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/view_tests.rs`, `apps/rune/src/editor/backend/tests.rs`

### RNC-header-status

The system SHALL render the header with the goko mark and wordmark, a persistent
6 px connection dot in a 12 px halo (success while the daemon client is
connected, danger otherwise) whose wordmark group carries an accessible name
and hover tooltip ("Connected to the Goko daemon" / "Disconnected from the
Goko daemon"), one usage chip per `Data::usage` entry, and a settings button;
a "Reconnecting…" pill appears on the right only while disconnected, entering
with a short fade and small scale-up, whose help text is the daemon's last
disconnect reason or "Waiting for the Goko daemon" when there is none, with no
manual retry control.

#### Scenario: daemon connected

- GIVEN the daemon client completed the hello handshake
- WHEN the view renders
- THEN the connection dot is success-coloured and no Reconnecting… pill is shown

#### Scenario: daemon unreachable

- GIVEN the daemon client failed to connect or lost the socket
- WHEN the view renders
- THEN the connection dot is danger-coloured and the Reconnecting… pill renders beside the settings button with the last reason as its help text

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/data.rs`

### RNC-needs-you

The system SHALL offer a Needs you picker beside the workspace selector when any live session has the existing Waiting activity, listing waiting sessions across workspaces with their location and opening the chosen session's terminal pane through the editor draft guard.

#### Scenario: choose a session in another workspace

- GIVEN a waiting agent in a split tab in another workspace
- WHEN the user picks it from Needs you
- THEN the app selects its workspace and opens that tab with the agent's pane focused

#### Scenario: cancel navigation

- GIVEN an unsaved editor draft
- WHEN the user picks a waiting session and cancels the draft guard
- THEN the current editor, workspace and terminal selection stay unchanged

#### Scenario: waiting ends

- GIVEN a session is in the waiting list
- WHEN the session stops waiting or exits
- THEN it leaves the list, and a pick still pending behind the draft guard does not open it

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/view_tests.rs`

### RNC-nested-repo-import

The system SHALL, when Add Project selects a folder that is not a non-bare Git worktree root, scan it on a detached thread for nested non-bare Git worktree roots with bounded depth, repository count, directory count and time — skipping VCS metadata, hidden and heavy build directories, symlinks, and any directory inside an already-found repository — then show a modal review listing every candidate selected with a group-name field and the actions Import as group, Import separately and Open as Folder, revalidating each imported path on the worker for containment and worktree-root status and reporting imported, already-known and failed counts; a Git worktree root takes the existing direct Add Project path, and a plain folder with no candidates offers only Open as Folder.

#### Scenario: plain parent folder with nested repositories

- GIVEN a folder that is not a Git worktree root and contains two nested Git worktree roots
- WHEN the user chooses it in Add Project
- THEN a modal review lists both candidates selected with the folder name as the group name, and Import as group registers the folder as a folder project and both repositories as its child projects in the selected workspace

#### Scenario: import separately or open the folder

- GIVEN the same review is open
- WHEN the user chooses Import separately
- THEN both repositories are registered as top-level projects in the selected workspace and the folder is not registered; choosing Open as Folder instead registers only the folder as a folder project

#### Scenario: bounded scan and partial import

- GIVEN a folder whose scan reaches the repository, directory or time bound, or a selected path fails revalidation
- WHEN the scan finishes or the import runs
- THEN the review shows a truncation or timeout notice, successful repositories are registered, and failed or already-known paths are reported without aborting the others

#### Scenario: no candidates or a Git root

- GIVEN the selected folder is a Git worktree root, or is a plain folder with no nested Git worktree root
- WHEN Add Project selects it
- THEN a Git root is registered directly with no review, and a plain folder with no candidates offers Open as Folder or Cancel

Evidence: `crates/app-core/src/project_scan.rs`, `crates/app-core/src/projects.rs`, `crates/app-core/src/store.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sidebar.rs`

### RNC-new-tab

The system SHALL open a terminal tab for a successfully created daemon
session: New tab starts a shell, and its adjacent menu starts an agent preset
or custom command for the active checkout. Unavailable agents are disabled
with the reason "<binary> not found on PATH" in the tab bar and sidebar
launch menus. A failed spawn shows an error and opens no phantom tab.

#### Scenario: press New tab

- GIVEN `open_tabs` holds several titles and the daemon is connected
- WHEN New tab is pressed
- THEN `session.create` runs for the active checkout, the session metadata is recorded, a matching tab opens and activates, and `selected_session` follows the real `SessionInfo`

#### Scenario: spawn fails

- GIVEN the daemon rejects `session.create`
- WHEN New tab is pressed
- THEN an error notice shows and no tab or session row appears

#### Scenario: start an agent from the tab bar

- GIVEN an available agent and an active checkout
- WHEN the agent is chosen from the New tab menu
- THEN `session.create` runs for that agent in the active checkout

#### Scenario: agent not installed

- GIVEN an agent whose binary is not on PATH
- WHEN either menu opens
- THEN its entry is disabled and states "<binary> not found on PATH"

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/view_tests.rs`, `crates/app-core/src/agents.rs`, `crates/app-core/src/store.rs`

### RNC-notice-expiry

The system SHALL close the global notice toast 8 seconds after it was last set, restart that timer when a notice with different text replaces it, and keep the toast's close button.

#### Scenario: expiry and replacement

- GIVEN a notice shown at time 0
- WHEN a second notice with different text replaces it at 7 seconds
- THEN the first does not close at 8 seconds and the second closes at 15 seconds

Evidence: `apps/rune/src/main.rs`

### RNC-project-map

The system SHALL provide a searchable, keyboard-accessible Workspace → Project map from plain `⌘K` or a sidebar button in Terminal/Editor, with workspace-only selection preserving the checkout and project selection atomically choosing its current owning workspace and root checkout through the draft guard while preserving the app view, terminal tabs and sessions, and with a folder project's child repository projects shown indented under their parent project row.

#### Scenario: inspect and search membership

- GIVEN registered projects in Default and named workspaces, including duplicate project names and a folder project with two child repositories
- WHEN Project Map opens and a trimmed case-insensitive workspace name, project name or root path is entered
- THEN matching projects appear under their owning workspace headings with distinguishing paths, a workspace-name or parent-project match includes that group's projects, a child match keeps its parent heading, and current workspace/project markers remain distinct from the keyboard cursor

#### Scenario: select a workspace

- GIVEN the map shows a valid workspace heading
- WHEN the user clicks it or activates it with Enter
- THEN the map closes, the sidebar selects and remembers that workspace through the existing settings path, and the checkout, view, tabs and sessions stay unchanged

#### Scenario: jump to a project

- GIVEN a project belongs to another workspace and no dirty draft blocks selection
- WHEN its map row is clicked or activated with Enter
- THEN the map closes, its current owning workspace is selected, its root checkout becomes active, the sidebar reveals its row, the existing view remains unchanged, and terminal visibility and selection follow the active project as described in [RNC-project-terminals](#rnc-project-terminals)

#### Scenario: jump to a child repository

- GIVEN a folder project has two child repository projects and no dirty draft blocks selection
- WHEN one child row is clicked or activated with Enter
- THEN the map closes, the child's owning workspace and root checkout become active, and the sidebar reveals the child row under its parent

#### Scenario: cancel or fail a draft save

- GIVEN a dirty draft and a project jump requiring the draft guard
- WHEN Cancel is chosen or Save fails
- THEN the prior workspace, checkout and document remain selected and no destination workspace setting is written

#### Scenario: membership changes while a guard waits

- GIVEN a project was chosen and the draft guard is waiting
- WHEN the project moves to another workspace before navigation resumes
- THEN navigation uses its current owning workspace; a removed project or missing owner instead shows a notice and changes neither selection

#### Scenario: map owns input and dismisses

- GIVEN the map is open
- WHEN the user types, pastes, uses Up/Down or Enter, or dismisses with Escape, close or scrim
- THEN input stays in the map, navigation stays visible, dismissal restores usable prior focus without switching selection, and underlying terminal/editor actions do not run

#### Scenario: unavailable data and shortcut ownership

- GIVEN initial lists are loading, reads failed, results are empty, or another modal/terminal composition owns input
- WHEN the map is displayed or plain `⌘K` is attempted
- THEN loading/error/empty/no-results states remain distinguishable, unready initial data cannot be selected, failed reads can retry through existing refresh requests, and the shortcut does not override another input owner or open from Settings

Evidence: `apps/rune/src/project_map.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/navigation.rs`
### RNC-project-terminals

The system SHALL show only the active project's session rows and terminal tabs, including its worktrees, remember its active tab in memory, preserve other projects' running sessions and tab layouts, and apply numbered tab shortcuts to the visible tabs; if no project is active in the selected workspace, only its standalone terminal tabs appear, while selecting a project session from the sidebar activates its project in Terminal and focuses that session without changing the editor checkout.

#### Scenario: switch projects and return

- GIVEN projects A and B have open tabs and A is active
- WHEN B is selected through the sidebar, editor picker or Project Map, then A is selected again
- THEN each selection shows only that project's sessions and tabs and restores its remembered tab and pane without stopping or deleting other sessions

#### Scenario: workspace selected without a project

- GIVEN the selected workspace contains multiple projects with open tabs and a standalone shell, but none of those projects is active
- WHEN the tab strip is shown
- THEN only the standalone shell appears; selecting a project's session in the sidebar activates that project and focuses the same terminal

#### Scenario: project with no tab

- GIVEN A has a selected terminal and B has no open tab
- WHEN B becomes active
- THEN the terminal start screen appears, no session is selected and terminal input cannot reach A

#### Scenario: visible tab shortcuts

- GIVEN tabs belonging to multiple projects and one active project
- WHEN Command plus a digit from 1 through 9 is pressed
- THEN it selects the corresponding visible tab, or does nothing when that visible position is absent

#### Scenario: session creation completes after switching

- GIVEN a session launch for A is pending and B becomes active
- WHEN A's launch completes
- THEN its tab is retained for A without replacing B's selected terminal

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/main.rs`, `apps/rune/src/view_tests.rs`

### RNC-project-workspaces

The system SHALL persist named workspaces with exactly one membership per registered project, migrate existing projects into a permanent Default workspace, and let the user select, create, rename, remove, and move projects between workspaces from the sidebar, renaming and removing through buttons on that workspace's own row in the workspace selector (disabled on Default), without changing project files, running sessions, tabs, or the editor checkout; moving a folder project moves its child repository projects to the same workspace in one transaction, moving a child detaches it from its parent, and removing a workspace moves its parents and children to Default with their hierarchy preserved.

#### Scenario: migrate and restore

- GIVEN an existing database of registered projects and sessions
- WHEN the app upgrades and opens
- THEN Default contains every existing project with the same ids and session associations; a previously selected valid workspace is restored, otherwise Default is selected

#### Scenario: create and move

- GIVEN Default is selected and a project is registered there
- WHEN a named workspace is created and the project is moved to it
- THEN the new workspace is selected on creation and the project appears only in the destination after the move succeeds

#### Scenario: move a folder project or child

- GIVEN a folder project with two child repository projects
- WHEN the parent is moved to another workspace
- THEN the parent and both children appear only in the destination; when a child is moved instead, it appears in the destination as a root project and the parent keeps its other children

#### Scenario: remove a workspace

- GIVEN a named workspace contains projects and may be selected
- WHEN its removal is confirmed
- THEN its projects move to Default atomically, Default becomes selected if necessary, project files and running sessions remain untouched, and any parent/child hierarchy is preserved

#### Scenario: rename or remove from a workspace's row

- GIVEN the workspace selector is open and Default is the selected workspace
- WHEN the pointer highlights the row of a named workspace and its Remove button is pressed, or the same for Rename
- THEN the selector closes, that row's workspace gets the removal confirmation or the rename prompt, and the selected workspace is unchanged

#### Scenario: a workspace button from the keyboard

- GIVEN the workspace selector is open with a named workspace highlighted
- WHEN Tab moves focus from the search field and Space is pressed
- THEN the highlighted row's Rename button is pressed and the rename prompt opens for that workspace

#### Scenario: Default's buttons are disabled

- GIVEN the workspace selector is open
- WHEN the pointer highlights the Default row and presses its Rename or Remove button
- THEN the buttons read "Default can't be renamed" and "Default can't be removed", take no keyboard focus, and pressing one changes nothing and leaves the selector open

#### Scenario: invalid or failed mutation

- GIVEN a blank or case-insensitive duplicate name, a missing id, or a storage failure
- WHEN the mutation is submitted
- THEN an error is shown and the existing workspace selection and membership remain intact

Evidence: `crates/app-core/src/store.rs`, `crates/app-core/src/projects.rs`, `crates/rune-kit/src/combobox.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/view_tests.rs`
### RNC-prune-worktrees

The system SHALL offer Prune missing worktrees in a git project's More menu only while at least one of its worktrees is `missing`, run `git worktree prune` in the project root when chosen, refresh that project's worktree list, and touch no folder or session.

#### Scenario: prune

- GIVEN a project with a worktree whose folder was deleted
- WHEN Prune missing worktrees is chosen
- THEN Git's record of that worktree is removed, the list refreshes, and a live linked worktree remains

#### Scenario: nothing to prune

- GIVEN a project with no missing worktree
- WHEN its More menu opens
- THEN the entry is absent

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/worktrees.rs`

### RNC-remove-confirm

The system SHALL ask for confirmation in an inline sidebar row before Remove worktree and Remove project run: the worktree row names the folder, says whether it has uncommitted changes (refreshed when the row opens), and states how many sessions that have not ended run in it, while the project row states that only the registration is removed, its sessions become Unassigned, and its files stay — adding that a folder project's child repositories stay registered without the group — Cancel changes nothing, running sessions are never stopped, and Confirm lets Git discard uncommitted files only when the row did not say the worktree has none.

#### Scenario: a file written after the row said clean

- GIVEN a confirmation row that says the worktree has no uncommitted changes
- WHEN a file is written in it and Confirm is pressed
- THEN Git refuses the removal, the notice shows Git's message, and the worktree and its files remain

#### Scenario: confirm a dirty worktree removal

- GIVEN a worktree row whose `dirty` value is true with two running sessions attached
- WHEN Remove worktree is chosen
- THEN an inline row names the folder, shows the uncommitted-changes line and "2 sessions", and nothing is removed until Confirm is pressed

#### Scenario: confirm a folder project removal

- GIVEN a folder project with two child repository projects
- WHEN Remove project is chosen
- THEN the confirmation states that the two child repositories stay registered without the group and that files stay; Confirm removes only the folder's registration and leaves both child rows at the top level

#### Scenario: cancel

- GIVEN a removal confirmation row is open
- WHEN Cancel is pressed
- THEN no request is enqueued and the row closes

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/main.rs`
### RNC-session-account-label

The system SHALL label every Claude/Codex session row and, on macOS and Linux, every Devin preset session row with the launch account, derived from the row's own argv: `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `XDG_DATA_HOME` names the matching account (or the folder basename if removed), and plain argv names Default.

#### Scenario: named-account session

- GIVEN a session whose argv starts `env CLAUDE_CONFIG_DIR=/accts/work`
- WHEN the sidebar renders its row
- THEN the label reads `Claude · work`

#### Scenario: Devin account changed after launch

- GIVEN a Devin session launched with the data root for the named account `Work`
- WHEN another Devin account becomes active
- THEN the existing session still shows `Work`

#### Scenario: removed-account session

- GIVEN a session whose argv names a folder no stored account owns
- WHEN the sidebar renders its row
- THEN the label shows the folder's last component

Evidence: `apps/rune/src/data.rs`, `apps/rune/src/sidebar.rs`

### RNC-session-actions

The system SHALL let the controls strip's Stop end a session without
removing its pane, and ask for confirmation before Close pane, the sidebar
close action, or a tab's close button would stop a live session. This
includes idle shells, because their prompt does not prove that no commands
are running. Cancel leaves sessions untouched. If all affected sessions
have ended, closing needs no confirmation. Deleting a placed session clears
its metadata and collapses its pane or removes its now-empty tab.

#### Scenario: stop a running session

- GIVEN the selected session's state is `Running`
- WHEN Stop is pressed
- THEN `session.stop` is sent and the badge/elapsed update when the daemon reports the new state

#### Scenario: close a live shell

- GIVEN a live shell in a terminal pane
- WHEN Close pane or the tab's close button is pressed
- THEN Cancel leaves the shell running, and Stop and close starts the stop-then-delete lifecycle

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `crates/app-core/src/store.rs`

### RNC-settings-page

The system SHALL render the Settings view as a section rail (Editor,
Appearance, Accounts, ACP agents, Updates) beside the active section instead
of a placeholder: Editor exposes the native indentation preference (auto/2/4/8
spaces/tabs, persisted under `goko.editor.indent`); Appearance offers
System, Dark+, Light, One Dark, Catppuccin Mocha and Dracula persisted
under `goko.theme` with `Ink::for_theme` palettes and System following the
OS appearance on macOS and Windows (Dark+ on Linux); Accounts lists both
agents' accounts with add (name + folder), rename, remove (metadata-only —
the folder and credentials stay)
and set-active actions, a sign-in action for the named accounts only (the
Default account has none — `accounts::sign_in_launch` refuses it, its login
belongs to a terminal), and a successful add auto-requests the agent's
sign-in session; the add and rename forms keep their drafts until the
matching worker reply arrives — a failed or refused submission shows the
reason inline and never loses what was typed — and a stale reply never
clears the form in front of the user; ACP agents expose each preset's
enabled flag plus command/prompt drafts saved together through `agents_set`
on the ACP runtime, and Reset removes that agent's stored override
(`acp::agents_reset`) so the preset is restored instead of being recreated
by the next store read; Updates names the running version, looks for a newer
release with a build for this machine (`latest.json` of the latest GitHub release, once
`goko.update_auto` is read at startup, every six hours (30 minutes after a failed
try) and on "Check for updates"; its "Check for updates automatically" switch
(`goko.update_auto`) and `GOKO_NO_UPDATE_CHECK` stop the automatic one) and,
when one is out, says so, shows the update banner under the header
(`chrome::update_banner`: version, first change, What's new, Later, which skips
that version in `goko.update_skipped` until a newer one, and Update or the
install command; "Updating…" and "installed, reopen" while and after it installs),
shows what changed in it (the `notes` of `latest.json`, the release's
`CHANGELOG.md` entry, when it has any) and offers "Update now": the installer
run over this copy (the folder holding `Goko.app` on macOS, the `goko` data
folder on Linux), after which the page says to restart Goko; a failed install
raises a toast with the installer's last message and keeps the release available.
A copy the installer would not replace (built from source, renamed, run from a
disk image) or cannot write to is offered the install command to copy instead.
Editor also offers [Vim mode](rune-editor.md#rne-vim-mode). Settings writes
use the backend queue or the ACP runtime.

#### Scenario: persist a theme

- GIVEN the Appearance section
- WHEN "Dracula" is chosen
- THEN the palette switches immediately and `goko.theme` stores `dracula`,
  restored on the next launch

#### Scenario: add an account

- GIVEN the Accounts section's add form with a name and folder
- WHEN Add is pressed
- THEN the account is created, activated, and its sign-in session is
  requested automatically

#### Scenario: a refused account

- GIVEN the add form holds a name and folder
- WHEN the worker rejects the add (a taken name, a refused queue)
- THEN the form keeps its name and folder and shows the reason inline

#### Scenario: sign in a named account

- GIVEN a named account row
- WHEN Sign in is pressed
- THEN the agent's login session starts in the account's folder

#### Scenario: remove an account

- GIVEN a named account's Remove with confirmation
- WHEN it is confirmed
- THEN only the stored row is deleted — the account folder stays on disk

#### Scenario: reset an ACP agent

- GIVEN an ACP agent's command was customized and saved
- WHEN Reset is pressed
- THEN the stored override is removed and the preset is effective again

#### Scenario: a newer release

- GIVEN the Updates section is open
- WHEN the check finds a release newer than the running version
- THEN the section shows the running version, says the newer one is available and offers "Copy install command"; a failed automatic check stays silent, one the user asked for shows its reason

Evidence: `apps/rune/src/settings.rs`, `apps/rune/src/update.rs`, `apps/rune/src/theme.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/acp.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/accounts.rs`, `crates/app-core/src/acp.rs`

### RNC-settings-toggle

The system SHALL toggle `State::view` between `Settings` and `Terminal` when
the header settings button is pressed; `Settings` replaces the whole workspace
column (tab strip, controls, content) with the native settings page —
Editor/Appearance/Accounts/ACP agents/Updates sections. The press routes
through the editor's draft guard, so leaving the Editor with unsaved work raises Save/Discard/Cancel
before the view changes. The button is a keyboard-focusable toggle named
"Settings" with a tooltip, pressed (`checked`) while `view` is `Settings`; it
shows that state as an accent tint with the gear turned one 60° notch (a
spring, instant under Reduce Motion), and gives hover wash, press wash and a
0.95 press scale as feedback.

#### Scenario: open settings

- GIVEN `view` is `Terminal`
- WHEN the settings button is pressed
- THEN `view` becomes `Settings` and the workspace column shows the settings page

#### Scenario: leave settings

- GIVEN `view` is `Settings`
- WHEN the settings button is pressed again
- THEN `view` returns to `Terminal`

#### Scenario: guarded press from a dirty editor

- GIVEN `view` is `Editor` and the open file has unsaved changes
- WHEN the settings button is pressed and the user chooses Cancel
- THEN `view` stays `Editor` with the draft intact

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/navigation.rs`

### RNC-sidebar-accessible-names

The system SHALL give every sidebar button an accessible name that includes its target: disclosure buttons read "Collapse <name>" or "Expand <name>", and row actions read "New session in <row name>", "More actions for <row name>", "Stop session <title>", and "Close pane <title>", with " (2)", " (3)" appended to repeated names so none is shared.

#### Scenario: no unnamed or duplicate names

- GIVEN a sidebar with several projects, a worktree group, and a session
- WHEN the accessibility tree is read
- THEN no sidebar button has an empty name and no two action buttons share a name

Evidence: `apps/rune/src/sidebar.rs`

### RNC-sidebar-dock

The system SHALL dock the project sidebar on either edge of the window, left or right, rendering it beside the workspace column with the 8 px resize separator between them, persisting the choice under `rune.sidebar_position` so it survives restarts, and inverting the separator's drag direction when docked right so dragging toward the workspace widens the sidebar.

#### Scenario: dock the sidebar right

- GIVEN the sidebar docked left
- WHEN the user picks Right under Settings → Appearance → Sidebar position
- THEN the workspace column renders to the left of the sidebar, the separator sits on the sidebar's leading edge, and the choice persists under `rune.sidebar_position`

#### Scenario: docked-right resize direction

- GIVEN the sidebar docked right
- WHEN the separator is dragged toward the workspace, or an arrow key steps it
- THEN the sidebar widens rather than narrows, and the new width persists

#### Scenario: side restored on launch

- GIVEN a previously persisted `rune.sidebar_position` value of `right`
- WHEN the app starts
- THEN the sidebar opens on the right

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/main.rs`, `apps/rune/src/settings.rs`

### RNC-sidebar-projects

The system SHALL render the selected workspace's registered projects and per-project worktree lists from the editor backend — never mock rows — with one expandable project row (chevron, folder icon, name, missing badge, checkout status, branch label), child repository projects of a folder project indented under their parent row and expanded by the parent's chevron, a collapsible Worktrees group for linked checkouts, real daemon sessions nested under matching checkouts subject to the active-project filter in [RNC-project-terminals](#rnc-project-terminals), an Other sessions group for project sessions matching no checkout, honest loading/error/empty-group states, Add Project through the native folder picker and the nested-repository review in [RNC-nested-repo-import](#rnc-nested-repo-import), and a Rescan repositories action on a folder project's More menu; Unassigned sessions appear only in Default when no project is active, while switching workspaces leaves existing tabs, sessions, and editor checkout intact.

#### Scenario: selected workspace

- GIVEN projects in two workspaces with worktrees and live sessions
- WHEN one workspace is selected
- THEN its projects and worktrees render, with nested sessions subject to the active-project filter, including a per-project worktree failure under only that row and unmatched sessions under Other sessions; the other workspace's project rows are hidden without stopping sessions or changing the editor checkout

#### Scenario: Unassigned and empty group

- GIVEN unassigned sessions and a named workspace with no projects
- WHEN the named workspace is selected
- THEN it shows an empty-group hint and Add Project, without Unassigned; Default shows Unassigned when no project is active

#### Scenario: add or move project

- GIVEN a workspace is selected
- WHEN a new folder is registered or an existing project is explicitly moved there
- THEN its project row appears there after the storage write succeeds; re-adding an already registered folder keeps its existing membership and reports that workspace

#### Scenario: folder project with child repositories

- GIVEN a folder project with two child repository projects in the selected workspace
- WHEN its row is expanded or collapsed
- THEN both child rows render indented under it as full project rows and collapse with it, and pressing a child row selects that child's root checkout through the shared draft guard

#### Scenario: loading or storage failure

- GIVEN project or workspace data is loading or fails to load
- WHEN the sidebar renders
- THEN it shows the loading state or error instead of fabricating project rows

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/data.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/state.rs`, `apps/rune/src/main.rs`, `crates/app-core/src/projects.rs`, `crates/app-core/src/store.rs`, `crates/app-core/src/worktrees.rs`
### RNC-sidebar-resize

The system SHALL let the user drag the separator on the sidebar's inner edge —
its right edge when the sidebar is docked left and its left edge when docked
right ([RNC-sidebar-dock](#rnc-sidebar-dock)) — to resize it between 220 and
480 px, following the pointer along that edge and persisting the chosen width
through the app settings store so it survives restarts.

#### Scenario: drag within bounds

- GIVEN the sidebar at its default width
- WHEN the separator is dragged
- THEN the width follows the pointer clamped to 220–480 px and the setting is
  saved

#### Scenario: width restored on launch

- GIVEN a previously persisted width of 300 px
- WHEN the app starts
- THEN the sidebar opens at 300 px

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/store.rs`
### RNC-sidebar-row-actions

The system SHALL reveal per-row hover actions matching the desktop: project
and worktree rows offer a New-session menu (agent presets discovered through
`app_core::agents`, plus a custom command) that issues `session.create` in
that checkout and records session metadata, and a "more actions" menu
(Open Editor, Refresh worktrees, Create worktree, Remove worktree on
worktree rows; Open Editor, Create worktree, Refresh worktrees, Remove
project on project rows) routed through the editor backend's guarded lanes;
session rows offer Stop and Close pane, with the close guard in
[RNC-session-actions](#rnc-session-actions). A custom command is split into
shell words — a quoted argument stays one word — and an empty or unparseable command is refused
with a notice instead of starting a session.

#### Scenario: spawn a session from a project row

- GIVEN a registered project row with its hover actions revealed
- WHEN New session → an agent is chosen
- THEN `session.create` runs with the agent's resolved argv in the project
  checkout, metadata is recorded, and the session appears nested under it

#### Scenario: a preset without accounts launches

- GIVEN the Shell or OpenCode preset is chosen
- WHEN the worker resolves its argv
- THEN it launches with its existing command and no stored account lookup

#### Scenario: named Devin account launches

- GIVEN a named Devin account is active on macOS or Linux
- WHEN the Devin preset is chosen
- THEN the new session starts in that checkout using the active account's isolated environment

#### Scenario: two launches at once

- GIVEN two rows ask for an agent before either answer arrives
- WHEN the answers land, in either order
- THEN each answer starts its own request's session in its own checkout

#### Scenario: a refused launch

- GIVEN the account folder was removed or the agent's binary disappeared
- WHEN the argv reply fails
- THEN the failure is shown as the notice and no session starts

#### Scenario: remove a worktree

- GIVEN a worktree row's more-actions menu
- WHEN Remove worktree is chosen and confirmed
- THEN the worktree is removed through git, the list refreshes, and the
  editor's stale-checkout handling applies if it was open

#### Scenario: actions hidden until hover

- GIVEN the sidebar renders
- WHEN no row is hovered
- THEN no action menu is visible; hovering a row reveals its actions without
  shifting layout

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/agents.rs`, `crates/app-core/src/worktrees.rs`, `crates/app-core/src/projects.rs`
### RNC-sidebar-selection

The system SHALL keep sidebar project/worktree row presses and the editor's
checkout selection in sync — committing a registered project root or listed
worktree as the editor's project+checkout through
`PendingNav::SelectCheckout` and the shared draft guard so unsaved work
prompts Save/Discard/Cancel first, and recording the committed checkout as
`active_workspace`, the sidebar row highlight, only after the guard passes,
so a cancelled or failed navigation restores the previous project, checkout,
highlight, and draft.

#### Scenario: worktree row selects the exact checkout

- GIVEN the editor is committed to one project's root checkout
- WHEN a worktree row — of the same or another project — is pressed
- THEN `SelectCheckout` commits that exact registered path and
  `active_workspace` highlights the matching row

#### Scenario: root row commits, Editor shows it on open

- GIVEN `view` is `Terminal`
- WHEN a project root row is pressed
- THEN the selection alone stays in Terminal with the root checkout committed;
  opening the Editor view then shows that same project+checkout

#### Scenario: dirty draft guards sidebar selection

- GIVEN the open file has unsaved changes
- WHEN a project or worktree row is pressed and the user chooses Cancel
- THEN project, checkout, workspace highlight, and draft are all unchanged;
  Discard or a landed Save commits the pending selection instead

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/data.rs`, `apps/rune/src/main.rs`

### RNC-sidebar-status-help

The system SHALL explain each sidebar status mark on hover: a warning dot reads "Uncommitted changes", a muted dot "Git status unknown", the `missing` badge "This folder no longer exists on disk", a truncated label shows its full text, and a usage chip states that its percentage is the share of that window already used.

#### Scenario: hover a dirty checkout

- GIVEN a checkout whose `dirty` value is true
- WHEN the pointer rests on its dot
- THEN the help text reads "Uncommitted changes"

#### Scenario: truncated worktree name

- GIVEN a worktree label wider than its cell
- WHEN the pointer rests on it
- THEN the help text is the complete label

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/theme.rs`, `apps/rune/src/chrome.rs`

### RNC-tab-activate

The system SHALL activate a workspace tab when its pill is pressed, setting
`active_tab` to that index and selecting the daemon session it names, which
also sets `active_workspace` to that session's resolved workspace through
`data::workspace_for_session` — sessions whose cwd matches a registered
checkout highlight it, others resolve to `__unassigned__`. A hovered inactive
tab washes lighter and lifts its title, and stays visibly distinct from the
active tab; tabs are keyed by title so neighbours slide into place when one
closes.

#### Scenario: press a tab

- GIVEN `open_tabs` holds several titles and `active_tab` points elsewhere
- WHEN the user presses a tab pill
- THEN `active_tab` becomes that index and `selected_session`/`active_workspace`
  follow the matching `SessionView` through `workspace_for_session`

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/daemon.rs`

### RNC-tab-close

The system SHALL start the stop-then-delete lifecycle for all panes when
the tab's close is accepted under [RNC-session-actions](#rnc-session-actions).
The tab is removed after its last pane is deleted; selection then follows
the remaining active pane, if any.

#### Scenario: close the active tab

- GIVEN three open tabs with the last one active
- WHEN its close proceeds after any required confirmation
- THEN closing starts for its panes; once all are deleted, selection moves to the new last tab

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/sessions.rs`

### RNC-tab-debug

The system SHALL offer a secondary-press tab menu with Copy Tab ID, Copy Goko Session ID, Copy Agent Session ID, and Copy Debug Info, resolving session actions against the target tab's focused pane, exposing agent IDs only when attributable to that session, and reporting approximate local process-tree RAM for the whole tab without blocking the UI.

#### Scenario: target tab and focused pane

- GIVEN a tab with multiple terminal panes
- WHEN its tab menu is opened
- THEN Tab ID identifies that tab, session copy actions identify its focused pane, and Debug Info includes every pane's Goko session ID and PID

#### Scenario: agent identity unavailable

- GIVEN a Claude, Codex, OpenCode, Devin, Antigravity, or Shell session
- WHEN the tab menu opens
- THEN an attributable agent conversation ID can be copied, otherwise the agent copy item is disabled with a reason; Shell has no agent conversation ID

#### Scenario: memory estimate

- GIVEN live sessions in a tab
- WHEN a worker sample is available
- THEN RAM sums unique local process RSS across its session trees, labels the value approximate, and excludes shared Goko UI/daemon and cloud memory; a missing sample is reported as unavailable rather than zero

Evidence: `apps/rune/src/tab_debug.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/session_debug.rs`

### RNC-tab-layout-persistence

The system SHALL save terminal tab order, titles and split trees in `rune.tabs`, retrying a refused or failed write while the app is running, retrying a failed or refused startup read and saving nothing until one read has succeeded, and restoring only panes whose sessions are still listed by the daemon.

#### Scenario: the layout write temporarily fails

- GIVEN the terminal layout has changed
- WHEN the worker queue refuses the write or the settings write returns an error
- THEN the app retries the current layout on a later poll without needing another layout change

#### Scenario: reopen the app with the daemon still running

- GIVEN a saved split layout and the daemon's session list
- WHEN the app restores its tabs
- THEN tab order and split directions return, and a split with a missing session collapses to its remaining pane

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/store.rs`

### RNC-terminal-attach

The system SHALL keep each session's terminal state in the daemon and attach
the Terminal view to the selected session: when the daemon supports it,
`terminal.subscribe {paint: true}` starts the stream with a first paint (an ANSI
rebuild of the retained scrollback, the screen, cursor and terminal modes,
sent as kind-1 frames marked `PAINT_SEQ`) followed by live kind-1 frames, all
parsed into the Ghostty VT grid rendered as styled runs; a daemon without
that support is attached through the retained raw replay. Keyboard input
encodes to `terminal.write`, viewport changes send `terminal.resize`,
`terminal.lagged` or a session switch resubscribes, `terminal.unsubscribe`
runs on detach, and an exited session keeps its final grid with input
suppressed.

#### Scenario: attach and interact

- GIVEN a running session selected in the Terminal view
- WHEN output frames arrive
- THEN the grid renders them; typing sends bytes the session receives (echo
  returns through the same path)

#### Scenario: GUI restart with retained history

- GIVEN a daemon kept a session while its output exceeded the raw replay buffer
- WHEN the GUI attaches again
- THEN the grid shows the current screen and the retained scrollback, and live
  output continues from the paint without a gap or duplicate

#### Scenario: no viewers

- GIVEN a session has no subscribers
- WHEN it writes output
- THEN the daemon's emulator keeps consuming it, so a later attach paints the
  current state

#### Scenario: lagged subscriber recovers

- GIVEN the terminal subscriber fell behind
- WHEN the daemon sends `terminal.lagged`
- THEN the client unsubscribes and resubscribes, and the new stream starts from
  a fresh paint (or the retained raw buffer on a daemon without paint)

#### Scenario: compatible legacy daemon

- GIVEN the daemon predates first paint
- WHEN Rune opens a session
- THEN it attaches with the raw replay and sends no unsupported request

#### Scenario: switch sessions

- GIVEN session A attached
- WHEN session B is selected
- THEN A is unsubscribed, B subscribes, and B's paint or retained output and
  live output render

Evidence: `crates/daemon/src/terminal.rs`, `crates/daemon/src/pty.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/paint.rs`, `apps/rune/src/term.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/panes.rs`, `crates/protocol/src/frame.rs`, `crates/protocol/src/message.rs`

### RNC-terminal-current-branch

The system SHALL display the focused Terminal pane’s current Git branch beside the header path, read off the UI thread and refreshed on pane/cwd changes and every three seconds while Terminal is active, hiding stale or failed results and paths outside Git repositories.

#### Scenario: focused pane changes

- GIVEN terminal panes have different working directories
- WHEN focus or cwd changes
- THEN the badge uses only the focused pane’s cwd and never displays the previous target’s branch

#### Scenario: Git identity changes

- GIVEN Terminal is active in a Git repository
- WHEN Git switches branch or detaches HEAD
- THEN the next refresh displays the branch name or Detached with the short commit ID

#### Scenario: unavailable identity

- GIVEN the focused cwd is outside a Git repository or its Git read fails
- WHEN the read completes
- THEN no branch badge is displayed

Evidence: `apps/rune/src/terminal_branch.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`

### RNC-terminal-find

The system SHALL open a find bar over the focused terminal pane on `⌘F` in the Terminal view, search that session's whole retained grid and scrollback with rows the terminal wrapped joined (case-insensitive unless `Aa` is on), mark every match on screen with the current match stronger, and step through the matches, wrapping around, with `Enter`/`⇧Enter` or Next/Prev while scrolling the pane to each, keeping the keyboard in the query field until `Escape` closes the bar and returns it to the shell.

#### Scenario: find in scrollback

- GIVEN a pane whose scrollback holds `build failed` above the visible rows
- WHEN the user presses `⌘F` and types `build failed`
- THEN the bar shows `1 of 1`, the pane scrolls to the match, and the match is highlighted

#### Scenario: a match across a wrapped row

- GIVEN a line the terminal wrapped onto two rows
- WHEN the user searches for text that spans the break
- THEN it counts as one match and both rows show the highlight

#### Scenario: step and wrap

- GIVEN a query with three matches and the third current
- WHEN the user presses `Enter`
- THEN the first match becomes current; `⇧Enter` from there returns to the third

#### Scenario: keys stay out of the shell

- GIVEN the find bar open with its query focused
- WHEN the user types letters, then presses `Escape`
- THEN the letters edit the query and nothing is written to the session; `Escape` closes the bar, and the next typing reaches the shell

#### Scenario: no results

- GIVEN the find bar open
- WHEN the query matches nothing
- THEN the bar shows `No results` and no row is highlighted

#### Scenario: live output

- GIVEN the find bar open on a session that keeps printing
- WHEN new rows arrive that contain the query
- THEN the count updates within a fraction of a second, the marks follow, and the pane does not scroll by itself

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/find.rs`

### RNC-terminal-links

The system SHALL mark http(s) URLs, `file:///` URIs and file paths (with a `/` or a line suffix) in terminal rows as links, opening a URL in the browser, a `file:///` URI or a path without a line suffix as a preview tab ([RNC-file-preview](#rnc-file-preview)), a path with a line suffix inside the session's project checkout in the Editor at its line, and a type only the system can show in the system's default app, on a click — a press that begins and ends on the same link — while a drag that starts on a link and ends elsewhere still selects text, a repeated click on the same link within 700 ms opens once, and links take no keyboard focus.

#### Scenario: click a file link with a line

- GIVEN a terminal row showing `src/main.rs:10` for a file inside the session's project checkout
- WHEN the user clicks the path
- THEN the file opens in the Editor at line 10

#### Scenario: click a path without a line

- GIVEN a terminal row showing `src/main.rs` or `/tmp/out.log`
- WHEN the user clicks the path
- THEN the file opens as a preview tab, or a notice reports that it does not exist

#### Scenario: click a local file URI

- GIVEN a terminal row showing `file:///work/project/docs/plan.md`
- WHEN the user clicks the URI
- THEN the file opens in a read-only preview beside the live terminal, or a notice reports it is outside registered projects

#### Scenario: drag across a link

- GIVEN a terminal row showing a URL
- WHEN the user drags from the link to another row and releases
- THEN the rows are selected and nothing opens

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/file_preview.rs`, `apps/rune/src/main.rs`, `apps/rune/src/view_tests.rs`

### RNC-terminal-paste

The system SHALL paste into the focused terminal pane in this order: copied
file paths, non-empty text, then the path of a saved clipboard image. Paths
are shell-escaped, and the paste is bracketed if the terminal has that mode
enabled. For an image, the app writes a PNG under `pasted-images/` in the
Goko home and attempts to remove files older than a day there. If saving
fails, it shows a notice and pastes nothing.

#### Scenario: paste a screenshot into an agent

- GIVEN a terminal pane with bracketed paste enabled and a clipboard holding only an image
- WHEN the user pastes
- THEN the program receives the escaped path to the saved PNG as a bracketed paste

#### Scenario: text keeps pasting as text

- GIVEN a clipboard holding text, even with an image beside it
- WHEN the user pastes into a terminal pane
- THEN the text is pasted and no image is saved

#### Scenario: copied files paste as paths

- GIVEN files copied in Finder, which may also carry a name as text
- WHEN the user pastes into a terminal pane
- THEN their escaped paths are pasted, not the names

#### Scenario: the image cannot be saved

- GIVEN a clipboard holding only an image and a Goko home that cannot be written
- WHEN the user pastes
- THEN a notice says the image could not be saved and nothing is typed

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`

### RNC-terminal-selection

The system SHALL let terminal rows be selected by dragging — while the running program reports mouse capture a plain drag goes to the program and a Shift-held drag selects — copy the selection on release without requiring Cmd+C, trim each row's grid padding, still honor Cmd+C through the same transform, and put a program's own OSC 52 clipboard copy on the clipboard when it comes from a pane on screen and not from a replay.

#### Scenario: drag and release

- GIVEN terminal rows on screen
- WHEN the user drags across them and releases the press
- THEN the selection is on the clipboard with no grid padding, once per finished drag

#### Scenario: mid-drag frames

- GIVEN a selection drag in progress
- WHEN frames pass before the press releases
- THEN nothing is copied yet

#### Scenario: a program that captures the mouse

- GIVEN a pane whose program turned on mouse reporting, as Claude Code and Codex do
- WHEN the user drags across rows with Shift held and releases
- THEN the rows are selected and copied, while the same drag without Shift is reported to the program and selects nothing

#### Scenario: the program copies

- GIVEN a pane on screen whose program sends an OSC 52 clipboard copy
- WHEN the terminal parses it from live output
- THEN that text is on the clipboard, while a primary-selection copy, a hidden pane's copy, or one in replayed output is dropped

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/term.rs`, `apps/rune/src/main.rs`

### RNC-terminal-splits

The system SHALL let a workspace tab split into an arbitrary tree of
terminal panes: each pane attaches its own Ghostty VT-backed `Terminal`
(subscribe/replay/resize/ack lifecycle per attachment), the active pane
receives input and the controls strip, separators drag or arrow-key the
split ratio clamped to measured pane minimums, and closing a pane drives
its stop→delete→collapse lifecycle with a visible, retryable failure and
a force kill after the stop hangs.

#### Scenario: split a pane

- GIVEN a tab showing a session's pane
- WHEN "Split side by side" is pressed
- THEN a sibling pane splits the space, each side keeping its own terminal
  attachment and both rendering live output

#### Scenario: close a pane

- GIVEN a pane whose session is running
- WHEN its Close is confirmed
- THEN `session.stop` is sent, the pane collapses on delete, and a failure
  stays visible on the pane until retried or force-killed

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/sessions.rs`

### RNC-terminal-tab-icons

The system SHALL show the focused pane's agent icon beside each terminal tab title using the sidebar's agent glyphs, without replacing the title or adding a focus target.

#### Scenario: split tab changes focused agent

- GIVEN a tab has a Devin pane and a shell pane
- WHEN focus moves from the Devin pane to the shell pane
- THEN the tab shows the shell glyph instead of the Devin mark and keeps its title

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/theme.rs`

### RNC-terminal-wheel

The system SHALL route terminal wheel input according to the program's mouse and
alternate-screen modes, sending PTY wheel reports or alternate-scroll keys when
requested and otherwise scrolling terminal history, with Shift selecting history
instead of application reporting.

#### Scenario: primary history

- GIVEN primary-screen output has retained history and no mouse capture applies
- WHEN the user wheels upward
- THEN the view reveals older retained rows

#### Scenario: mouse reporting

- GIVEN the application requested terminal mouse reports
- WHEN the user wheels without Shift
- THEN the PTY receives reports with the correct direction, modifiers, coordinate encoding and bounds

#### Scenario: alternate scrolling

- GIVEN alternate screen and alternate-scroll are enabled without mouse capture
- WHEN the user wheels without Shift
- THEN the PTY receives correctly encoded Up/Down input rather than fabricated alternate-screen history

#### Scenario: explicit history override

- GIVEN a terminal application captures mouse or alternate scrolling
- WHEN the user wheels with Shift
- THEN the operation targets emulator history and emits no application wheel report; alternate-screen history may be empty

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`


### RNC-usage-accounts

The system SHALL refresh the usage snapshot and account list through the editor worker roughly every five seconds and check the active account in the Agents dropdown's account selectors. Claude and Codex retain their existing selectors and expiry-aware usage summaries. On macOS and Linux the Devin selector appears whenever at least one named Devin account exists, even without quota data, and never attributes Default's meter to a named account. "Manage accounts…" opens Settings > Accounts. Account mutations run on the worker, update the account view only on success, and report failures through the existing notice.

#### Scenario: quota windows refresh

- GIVEN a usage snapshot with a Claude five-hour limit
- WHEN the Agents dropdown renders and the limit expires
- THEN the meter refreshes and shows "reset" rather than the old percentage

#### Scenario: multiple Claude accounts

- GIVEN the Claude accounts view holds two accounts and a usage record is present
- WHEN the Agents dropdown opens
- THEN it checks the active account, and the user can select the other account or open Settings > Accounts

#### Scenario: multiple Devin accounts with no usage

- GIVEN the named Devin account `Work` and Default are available
- WHEN the user selects `Work` in the Agents dropdown
- THEN `Work` is checked on success and no quota is shown for it

#### Scenario: failed mutation

- GIVEN an account remove whose worker job fails
- WHEN the reply arrives
- THEN the cached view is unchanged and the notice shows the error

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/data.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/usage.rs`, `crates/app-core/src/accounts.rs`

### RNC-view-switch

The system SHALL switch between Terminal and the native Editor workspace through the view-switch radio group, showing the real-checkout Files, Changes, History, Stashes, and Servers views in Editor while guarding navigation away from an unsaved draft with Save, Discard or Cancel and preserving the switch's keyboard and motion behavior; the Terminal view renders the attached session's live PTY grid.

#### Scenario: switch to editor

- GIVEN `view` is `Terminal`
- WHEN the Editor item is pressed
- THEN `view` becomes `Editor` and the native editor offers real registered-project and checkout selection

#### Scenario: cancel navigation away from a draft

- GIVEN `view` is `Editor` and the current file has unsaved changes
- WHEN the Terminal item is pressed and the user chooses Cancel
- THEN the editor and its draft remain active; a failed Save also keeps the editor and draft active

#### Scenario: switch back after resolving a draft

- GIVEN `view` is `Editor` and there is no dirty draft, or Save/Discard has resolved it
- WHEN navigation to Terminal proceeds
- THEN `view` becomes `Terminal` and the attached session's terminal renders

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/term.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/editor/workspace.rs`, `apps/rune/src/editor/navigation.rs`

### RNC-workspace-attention

The system SHALL show a warning dot on the sidebar's workspace selector while any session in a workspace other than the selected one is waiting for the user, and append "· N need you" to that workspace's entry in the selector menu, using the same activity value as the session row's dot.

#### Scenario: a hidden session needs the user

- GIVEN two workspaces and a session waiting for the user in the one that is not selected
- WHEN the sidebar renders
- THEN the selector shows the warning dot and the other workspace's menu entry reads "· 1 need you"

#### Scenario: the session stops waiting

- GIVEN that session finishes its turn
- WHEN the sidebar renders
- THEN the dot and the suffix are gone

Evidence: `apps/rune/src/sidebar.rs`, `apps/rune/src/data.rs`, `apps/rune/src/sessions.rs`

### RNC-worktree-create-form

The system SHALL open the New-worktree form as a modal layer that owns the
keyboard while open: name (auto-synced path basename and branch until
touched), editable path with a native folder picker, new-branch or
existing-branch modes with base selection, and an optional env-file copy
with a worker-scanned preview. Creation sends `Req::WorktreeCreate` —
`worktrees::create` then `env_copy` — where a copy failure rides inside
the reply's `env` payload as partial success, the env report renders under
the sidebar's Worktrees group with Retry copy and Dismiss, and selection
of the new checkout routes through the dirty-draft navigation guard.

#### Scenario: create with env copy

- GIVEN the form filled with a name, path, new branch and env source
- WHEN Create is pressed
- THEN the worktree is created, the chosen `.env*` files are copied, and
  the new checkout becomes the selected workspace

#### Scenario: partial env failure

- GIVEN an env source whose copy fails
- WHEN the reply arrives
- THEN the worktree still exists, the env notice reports the failure, and
  Retry copy re-runs only the copy

Evidence: `apps/rune/src/editor/worktree_form.rs`, `apps/rune/src/main.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/backend.rs`, `crates/app-core/src/worktrees.rs`

## Flow

Terminal branch identity follows the focused pane’s session cwd, without falling back to the editor checkout. One background Git read runs at a time; results for a previous target are discarded. The header badge hides on target changes and failed reads. A three-second timer refreshes while Terminal is active; pending reads are checked every 50 ms.

`main.rs`'s `view` composes `chrome::header` full-width, then a row of
`sidebar::sidebar`, `sidebar::separator`, and a workspace column. When
`State::view` is `Settings` the column shows `settings::view`; otherwise it
holds `chrome::tab_bar` and the content area — `panes::terminal_workspace` for
`Terminal`, `editor::workspace::workspace` for `Editor`. The session controls
strip (`chrome::controls_bar`) renders only in the Terminal view. Chrome
functions read `State` and `Ink` (palette) and return an `El` element tree;
shared builders (`txt`, `ic`, `btn_sm`, `btn_icon`, `usage_chip`) live in
`theme.rs`. `setup` kicks `editor.refresh_projects()` once so the sidebar's
real data loads with the app.

The sidebar (`sidebar::sidebar`) reads the editor's project state —
`editor.projects`, `editor.sidebar_worktrees`, and its own disclosure maps —
never a fabricated list. Its project-root and worktree row presses call
`editor::navigation::navigate` with `PendingNav::SelectCheckout`, sharing the
draft guard and commit path with the editor's pickers; session-row and tab
presses only mutate `Data`/`State`.

Project Map opens from the sidebar button or plain `⌘K` in Terminal/Editor.
`project_map::rows` groups registered project IDs beneath their workspace IDs,
with case-insensitive substring matching of workspace/project names and root
paths. A workspace click uses `State::select_workspace`; a project click uses
`PendingNav::SelectMappedProject` through the shared draft guard. Its apply
step resolves the current root/owner, commits both selections, and reveals the
keyed sidebar row against the new layout. Both paths retain the current view;
project jumps preserve all terminal layouts and running sessions while displaying only the destination project’s tabs and restoring its remembered pane focus.

Project selection through the sidebar, editor picker or Project Map calls
`sync_selection` after the draft guard commits. `visible_tabs` filters every
pane by its session metadata’s project ID; the tab strip, numbered shortcuts,
terminal rendering, input target, split controls and output subscriptions use
that same scope. The sidebar keeps project navigation rows and worktrees
visible while filtering their session lists. A pending create for another
project retains its new tab without changing the visible project’s selection.
With no active project, only the selected workspace’s standalone terminals show;
opening a project’s session row makes that project Terminal’s without moving the
editor’s checkout.

Secondary-pressing a tab stores its stable ID and pointer position without
activating it. `tab_debug::menu_layer` resolves its focused pane for session
copy actions; Copy Debug Info includes all its panes. Selection writes through
`Tx::copy` and shows a copy notice. Escape or an outside press dismisses the
menu; a vanished or hidden target also clears it.

The existing two-second subagent worker scan reads process RSS alongside PID,
parent PID and command. `session_debug::sample` collects each live session's
tree plus attributed tools below shared Codex servers. The tab totals the union
of PIDs across panes. While its menu is open, that worker also inspects agent
processes' open session files with `lsof`; no process command or database read
runs on the UI thread.

## State changes

Runtime chrome state includes `open_tabs`, `active_tab`, `project_tabs`
(project ID → remembered tab ID), `selected_session`, `active_workspace`,
`view`, and the sidebar disclosure maps (`expanded`, `worktree_groups`,
`worktrees_open`). Tab and session controls, sidebar actions, and view changes
update this state.
`active_workspace` — the sidebar highlight — commits only inside the editor's
post-guard `select_checkout` on a sidebar selection, and clears when the
editor drops its checkout; session and tab presses resolve it through
`workspace_for_session` to `__unassigned__` for sessions whose cwd matches no registered checkout.
The chrome opens no daemon, socket, or database connection of its own; its
sidebar actions only enqueue jobs on the editor backend, which owns all
persistence and is documented in
[Rune editor](rune-editor.md#state-changes).

The tab snapshot stores tab order, titles and split directions, not focus or
split ratios. The app waits for both the startup settings read and the daemon's
session list before it can save a changed layout. Normal quit makes one final
queue attempt for any newer snapshot before the worker drains accepted writes.

Project Map's open flag, query and keyboard cursor are in memory. Only the
existing selected-workspace setting is persisted; no recent-project history is
written. Cancel or failed Save never commits the destination workspace setting.

The tab menu target, process snapshot, agent identity results, and sample clock
are ephemeral. They do not alter the daemon protocol, agent launch commands,
agent configuration, or persisted session metadata.

## Side effects

Terminal controls send session requests to the daemon; layout snapshots are
written through the backend settings queue. The sidebar's "Add Project"
button sends `Req::AddProject` (a storage write) and its
project/worktree presses commit a checkout selection whose section reads run
Git and file jobs — all on the editor backend's worker, documented in
[Rune editor](rune-editor.md#side-effects).

Stop captures provider identity on the backend worker, with a one-second
deadline before sending Stop even if no ID was found. Resume checks the
recorded executable, profile and checkout and reads the saved history from
that profile. The captured identity is in memory only. OpenCode uses a
per-launch TUI plugin under Goko's state directory and requests a fresh
report from the TUI before Stop. A launch with an explicit
`OPENCODE_TUI_CONFIG` keeps that setting and has no Goko route channel.

Project Map delegates selected-workspace persistence to the existing worker
`SetSetting` path and checkout reads to the existing editor refresh path. It
sends no session create/stop/delete request and changes no workspace membership
or project file; the draft guard's explicit Save retains its existing write.

Tab diagnostics read process metadata and, for a PID-owned Devin lock, validate
its basename with a read-only lookup of `sessions.id` in that agent's adjacent
database. Antigravity presence locks require a matching conversation database.
Claude transcript and Codex rollout filenames can identify their owning
process's conversation. The diagnostics read no conversation bodies and write
only the clipboard when the user selects a copy action.

The done sound spawns one detached audio player per chime — `afplay` on
macOS, else the first of `paplay`/`aplay`/`ffplay`/`mpv` that starts — and
writes a small synthesized WAV under the temp dir on non-macOS plays; it
fires at most once per second and only while the window is unfocused.

## Authorization & constraints

The daemon connection authenticates before sending session requests.
Editor operations enforce project and checkout validation in `app-core`;
see [Rune editor](rune-editor.md#authorization--constraints).

Project Map only selects registered IDs from the current caches and rechecks
project ownership after a guard delay. Existing app-core checkout validation
still applies. It owns keyboard, paste and IME fallback while open, is suppressed
by other modal owners/terminal composition, and is unavailable in Settings.

All adapters share the same menu: Claude, Codex, OpenCode, Devin, Antigravity,
and Shell. A PID-linked session file takes precedence over an explicit agent
launch/resume ID. Launch IDs carry a warning that switching conversations
inside the CLI can change them. Multiple candidate IDs disable agent copying.
Shared session databases, directory matches and creation times alone are not
used to guess an ID. In particular, a fresh OpenCode or Codex CLI using only a
shared store/server may expose no attributable ID; a known explicit resume ID
is still available to diagnostics. Stop never uses a prior launch ID in place
of the current conversation, except for Claude's recorded-ID flow. Shell has
no conversation ID of its own.

RAM is approximate local RSS, displayed in decimal MB. Each PID is summed once
per tab, but pages shared between different processes may still be counted
more than once. Goko UI/daemon, shared agent servers and cloud memory are
excluded. Values older than six seconds and missing process samples are
unavailable rather than zero. Keyboard, paste and terminal IME fallback do not
reach the terminal while the menu owns input.

## Error paths

`controls_bar` returns an empty element when no session is selected (and the
whole strip is absent in the Editor view). Closing the active project's last
tab clears `selected_session` and shows its start screen while retaining the
committed checkout highlight. Hidden tabs remain stored. Stop no-ops on
non-live states; split actions are disabled without a pane target or a
daemon connection. The sidebar
shows honest status rows — "Loading projects…", the `projects_error` text, or
the empty-registry hint — and never fabricates a project row; a per-project
worktree failure renders under that project's row only, and refused backend
enqueues surface queue-full errors on the projects/worktree state rather than
spinning forever. Editor-side navigation failures (dirty-draft guard, stale
replies, backend errors) are documented in
[Rune editor](rune-editor.md#error-paths).

Project Map distinguishes loading, failed reads, no registered projects, empty
workspace groups and no search results. Initial/unready data cannot activate a
row; Retry reuses project/workspace refresh requests. A vanished target or owner
shows a notice without changing checkout/workspace. Workspace persistence failure
keeps the in-memory selection and reports the existing queue/write error.

Terminal layout writes leave the previous snapshot acknowledged until the
settings worker reports success. A queue refusal or write error delays the
next attempt so an unavailable store does not cause a tight retry loop.

An unavailable process command, `lsof`, session file, or busy/unreadable Devin
database leaves the corresponding diagnostic unavailable; other copy actions
remain usable. A stale tab/session at selection time shows a notice instead of
copying a different target. Exited sessions cannot supply a current agent ID.

## Tests

`apps/rune` carries extensive inline `#[test]`/`#[tokio::test]` cases across
`src/` — the editor modules plus `view_tests` full-app scenes in `src/main.rs`
covering the view switch, chrome composition, the draft-guard modal, picker
layout, session-controls absence in the Editor view, and the sidebar→editor
scenes: real-project listing with sessions under Unassigned, root and
worktree row selection committing identity, dirty-guard Discard/Cancel,
status rows, and real-backend fixtures driving cross-project selection
including in-flight replies (the count grows per slice; `cargo test -p
goko-rune` is the current total). See
[Rune editor](rune-editor.md#tests) for the coverage inventory; no dedicated
chrome-only test module exists.

Project terminal runtime tests in `main.rs` cover sidebar row/tab filtering,
worktree sessions, numbered visible-tab shortcuts, restoring a split’s focused
pane, no input target or controls for a project with no tab, editor-picker and
Project Map switches, late create replies, and deleting the current project’s
last tab while a foreign tab remains.

Terminal layout tests in `apps/rune/src/panes.rs` cover split restore with
missing sessions, retry after queue refusal and storage failure, and writing
the latest tab order behind a pending write on quit.

Project Map tests in `apps/rune/src/project_map.rs`, `main.rs`, and
`editor/navigation.rs` cover grouping/filtering, stable duplicate IDs, cursor
updates, data readiness, stale targets, guarded Save/Discard/Cancel and failed
writes, shortcut/input/paste/IME isolation, focus return and dismissal, distant
sidebar reveal and narrow-window bounds in light/dark themes.

File preview tests cover the `file:///` URI decoder (escapes, remote hosts, NUL),
terminal links for URIs, wrapped URIs and paths, a click on a path outside any
project, a missing file and an image, the unchanged Editor jump for a path
with a line, no draft guard while a preview opens, selects or closes, the
eight-tab limit, stale-reply dropping, the menu entries by location, and the
worker read of text, binary, non-UTF-8, over-1 MiB, symlink, folder and
missing paths (`file_preview.rs`, `term.rs`, `view_tests.rs`,
`editor/backend/tests.rs`).

`tab_debug.rs` tests copy payloads for the clicked tab and a split's focused
pane, every pane's debug data, unique RSS totals, stale samples and deleted
targets. Its Rune runtime test secondary-clicks an inactive tab, checks menu
entries, reads the copied ID from an in-memory clipboard and dismisses with
Escape. `session_debug.rs` tests process parsing, unique/missing memory,
launch IDs for all five agents, PID-separated open files, read-only Devin ID
validation, Antigravity presence metadata, ambiguous/exited identities and
attributed tools without charging the shared server.

## Related

- [Architecture overview](../architecture/overview.md)
- [Rune editor](rune-editor.md)


## Sources

- `apps/rune/src/terminal_branch.rs`

- `apps/rune/src/bots/links.rs`
- `apps/rune/src/chrome.rs`
- `apps/rune/src/daemon.rs`
- `apps/rune/src/data.rs`
- `apps/rune/src/file_preview.rs`
- `apps/rune/src/editor/acp.rs`
- `apps/rune/src/editor/backend.rs`
- `apps/rune/src/editor/backend/apply.rs`
- `apps/rune/src/editor/backend/tests.rs`
- `apps/rune/src/editor/find.rs`
- `apps/rune/src/editor/navigation.rs`
- `apps/rune/src/editor/state.rs`
- `apps/rune/src/editor/workspace.rs`
- `apps/rune/src/editor/worktree_form.rs`
- `apps/rune/src/file_preview.rs`
- `apps/rune/src/handoff.rs`
- `apps/rune/src/handoff/tests.rs`
- `apps/rune/src/main.rs`
- `apps/rune/src/panes.rs`
- `apps/rune/src/project_map.rs`
- `apps/rune/src/sessions.rs`
- `apps/rune/src/settings.rs`
- `apps/rune/src/sidebar.rs`
- `apps/rune/src/sound.rs`
- `apps/rune/src/tab_debug.rs`
- `apps/rune/src/term.rs`
- `apps/rune/src/theme.rs`
- `apps/rune/src/view_tests.rs`
- `crates/rune-kit/src/combobox.rs`
- `crates/rune-kit/src/markdown/autolink.rs`
- `crates/app-core/src/accounts.rs`
- `crates/app-core/src/acp.rs`
- `crates/app-core/src/agents.rs`
- `crates/app-core/src/handoff.rs`
- `crates/app-core/src/handoff/tests.rs`
- `crates/app-core/src/opencode.rs`
- `crates/app-core/src/projects.rs`
- `crates/app-core/src/git_view.rs`
- `crates/app-core/src/session_debug.rs`
- `crates/app-core/src/store.rs`
- `crates/app-core/src/usage.rs`
- `crates/app-core/src/worktrees.rs`
- `crates/protocol/src/frame.rs`
- `crates/protocol/src/message.rs`
- `apps/rune/src/nested_import.rs`
- `crates/app-core/src/project_scan.rs`
- `apps/rune/src/update.rs`
- `crates/daemon/src/terminal.rs`
- `crates/daemon/src/pty.rs`
- `crates/daemon/src/server.rs`
- `crates/daemon/tests/paint.rs`
