# Delta

Merged into docs/llm/: 2026-11-29

## MODIFIED Requirements

### BOT-chat-file-links

Previously: clicking a local chat link switched to the full Editor workspace; it did not create a read-only tab beside terminal tabs.

Baseline:

````md
### BOT-chat-file-links

The system SHALL make bare local `file:///` links in owner messages and bare or Markdown local file links in bot and team member replies clickable; activating one opens a file from a registered project or worktree in the Editor through the existing path validation and navigation guard. File links outside a registered checkout are refused with a notice, and worker reports remain inert text.

#### Scenario: Open a local file from chat

- GIVEN a registered project or listed worktree containing `docs/plan.md`
- WHEN the owner clicks `file:///work/project/docs/plan.md` in a bot or team chat
- THEN the Editor opens that file; a path outside registered checkouts opens nothing

#### Scenario: Untrusted worker report

- GIVEN a worker report containing `file:///work/project/docs/plan.md`
- WHEN the owner clicks the report text
- THEN it does not navigate or open a file

Evidence: `crates/rune-kit/src/markdown/autolink.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/bots/chat.rs`, `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/view_tests.rs`
````

Replacement:

````md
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
````

### RNC-terminal-links

Previously: terminal links opened web URLs externally and path-with-line links in the Editor; bare local file URIs were not recognized.

Baseline:

````md
### RNC-terminal-links

The system SHALL mark http(s) URLs and file paths with line suffixes in terminal rows as links, opening a URL in the browser and a file inside the session's project checkout in the Editor at its line on a click — a press that begins and ends on the same link — while a drag that starts on a link and ends elsewhere still selects text, a repeated click on the same link within 700 ms opens once, and links take no keyboard focus.

#### Scenario: click a file link

- GIVEN a terminal row showing `src/main.rs:10`
- WHEN the user clicks the path
- THEN the file opens in the Editor at line 10, or a notice reports it cannot be opened

#### Scenario: drag across a link

- GIVEN a terminal row showing a URL
- WHEN the user drags from the link to another row and releases
- THEN the rows are selected and nothing opens

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`
````

Replacement:

````md
### RNC-terminal-links

The system SHALL mark http(s) URLs, local `file:///` URIs, and path-like tokens in terminal rows as links, opening web URLs externally, registered local file URIs in read-only preview tabs, and path-with-line links in the Editor at their line on a click — a press that begins and ends on the same link — while a drag that starts on a link and ends elsewhere still selects text, a repeated click on the same link within 700 ms opens once, and links take no keyboard focus.

#### Scenario: click a file link

- GIVEN a terminal row showing `src/main.rs:10`
- WHEN the user clicks the path
- THEN the file opens in the Editor at line 10, or a notice reports it cannot be opened

#### Scenario: click a local file URI

- GIVEN a terminal row showing `file:///work/project/docs/plan.md`
- WHEN the user clicks the URI
- THEN the file opens in a read-only preview beside the live terminal, or a notice reports it is outside registered projects

#### Scenario: drag across a link

- GIVEN a terminal row showing a URL
- WHEN the user drags from the link to another row and releases
- THEN the rows are selected and nothing opens

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/file_preview.rs`, `apps/rune/src/main.rs`, `apps/rune/src/view_tests.rs`
````

## ADDED Requirements

### RNC-file-preview-tabs

Page: `docs/llm/domains/rune-chrome.md`
Search: checked the RNC requirements in `docs/llm/domains/rune-chrome.md` and retired IDs in `docs/llm/INDEX.md`; none specifies a read-only file tab.

Requirement:

````md
### RNC-file-preview-tabs

The system SHALL show bounded, read-only file preview tabs beside live terminal tabs without replacing or stopping their sessions, open local `file:///` links from chat or terminal output only for files in registered project checkouts, reject escape paths, and offer explicit Open in Editor, Reveal in Finder, Copy Path, Copy Relative Path, and per-tab Word Wrap actions.

#### Scenario: Keep the terminal beside a preview

- GIVEN a live terminal tab and a chat link to a registered text file
- WHEN the owner opens the file and then selects the terminal tab
- THEN the file preview and terminal keep separate tabs, and the terminal session remains live

#### Scenario: Preview a local terminal link

- GIVEN a live terminal prints `file:///work/project/docs/plan.md` for a registered project
- WHEN the owner clicks the URI
- THEN a read-only file preview opens beside the terminal without replacing its session or changing an Editor draft

#### Scenario: Refuse an unregistered terminal file

- GIVEN a terminal prints `file:///etc/hosts` outside every registered checkout
- WHEN the owner clicks the URI
- THEN no preview opens, the terminal remains active, and a notice explains the refusal

#### Scenario: Choose a file action

- GIVEN a preview tab for `docs/plan.md`
- WHEN the owner chooses Copy Relative Path or toggles Word Wrap
- THEN the clipboard receives `docs/plan.md` or only that preview's line wrapping changes

#### Scenario: Bound and refuse file reads

- GIVEN a symlink outside the checkout, a binary file, a text file over 1 MiB, or eight existing preview tabs
- WHEN the owner tries to open another file
- THEN the symlink is refused, binary content is not rendered as text, oversize text is labeled truncated, and a ninth distinct tab is refused without closing another tab

Evidence: `apps/rune/src/file_preview.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/term.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/view_tests.rs`, `crates/app-core/src/git_view.rs`
````
