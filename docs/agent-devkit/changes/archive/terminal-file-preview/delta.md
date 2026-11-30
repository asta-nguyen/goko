# Delta

Merged into docs/llm/: 2026-11-30

Approved: 2026-11-30 — clicking a file path or `file:///` link in terminal output opens a read-only preview tab beside the terminal tabs, including files outside registered projects and images; a path with a line number in the session's checkout still opens the Editor at that line

## ADDED Requirements

### RNC-file-preview

Page: `docs/llm/domains/rune-chrome.md`
Search: checked every page with prefix RNC; no existing requirement covers a read-only file tab opened from a terminal link.

Requirement:

````md
### RNC-file-preview

The system SHALL open a read-only file tab beside the terminal tabs when a `file:///` URI, or a file path without a line suffix, is clicked in terminal output — showing numbered selectable text (read on the backend worker, cut at 1 MiB with a notice) or the image, video or audio the Editor's media pane shows, for any regular file on disk including one outside every registered project — keeping terminal sessions, Editor drafts and Editor tabs untouched, raising no draft guard to open, select or close a tab from the Terminal or another preview (leaving the Editor for a preview still asks about an unsaved draft), holding at most eight tabs, and offering Open in Editor and Copy Relative Path only for a file inside a registered project root or listed worktree.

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

- GIVEN eight preview tabs are open
- WHEN a ninth distinct file is clicked, or the only open preview is closed
- THEN a notice asks for a tab to be closed first, or the terminal view returns

#### Scenario: File menu

- GIVEN a preview tab of a file inside a registered project and one outside every project
- WHEN each tab's menu opens
- THEN both offer Reveal in Finder and Copy Path, only the first offers Open in Editor and Copy Relative Path, and text tabs add Word Wrap

Evidence: `apps/rune/src/file_preview.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/term.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/view_tests.rs`, `apps/rune/src/editor/backend/tests.rs`
````

## MODIFIED Requirements

### RNC-terminal-links

Previously: URLs and paths with line suffixes were links; a URL opened in the browser and a file inside the session's project checkout opened in the Editor.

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

The system SHALL mark http(s) URLs, `file:///` URIs and file paths (with a `/` or a line suffix) in terminal rows as links, opening a URL in the browser, a `file:///` URI or a path without a line suffix as a preview tab ([RNC-file-preview](#rnc-file-preview)), a path with a line suffix inside the session's project checkout in the Editor at its line, and a type only the system can show in the system's default app, on a click — a press that begins and ends on the same link — while a drag that starts on a link and ends elsewhere still selects text, a repeated click on the same link within 700 ms opens once, and links take no keyboard focus.

#### Scenario: click a file link with a line

- GIVEN a terminal row showing `src/main.rs:10` for a file inside the session's project checkout
- WHEN the user clicks the path
- THEN the file opens in the Editor at line 10

#### Scenario: click a path without a line

- GIVEN a terminal row showing `src/main.rs` or `/tmp/out.log`
- WHEN the user clicks the path
- THEN the file opens as a preview tab, or a notice reports that it does not exist

#### Scenario: drag across a link

- GIVEN a terminal row showing a URL
- WHEN the user drags from the link to another row and releases
- THEN the rows are selected and nothing opens

Evidence: `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`
````

### RNE-external-open

Previously: clicking any terminal file link in the session's checkout used this path.

Baseline:

````md
### RNE-external-open

The system SHALL route external open-file/line requests through the backend
worker, validating the project, checkout and relative path before opening the
document once at the requested line. In the app, clicking a terminal file link
in the session's checkout uses this path.

#### Scenario: Valid external open

- GIVEN a registered project/checkout and a relative file path inside it
- WHEN an external open request arrives
- THEN the worker validates the checkout, the file opens at the requested line, or the request queues behind an in-flight checkout switch and applies once

#### Scenario: Malformed or wrong-checkout request

- GIVEN an absolute path, a `..` segment, or a checkout that fails validation
- WHEN the request is processed
- THEN it is rejected before any file opens

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/state.rs`
````

Replacement:

````md
### RNE-external-open

The system SHALL route external open-file/line requests through the backend
worker, validating the project, checkout and relative path before opening the
document once at the requested line. In the app, clicking a terminal file link
with a line suffix in the session's checkout, and Open in Editor from a file
preview of a file inside a registered project, use this path.

#### Scenario: Valid external open

- GIVEN a registered project/checkout and a relative file path inside it
- WHEN an external open request arrives
- THEN the worker validates the checkout, the file opens at the requested line, or the request queues behind an in-flight checkout switch and applies once

#### Scenario: Malformed or wrong-checkout request

- GIVEN an absolute path, a `..` segment, or a checkout that fails validation
- WHEN the request is processed
- THEN it is rejected before any file opens

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/state.rs`
````
