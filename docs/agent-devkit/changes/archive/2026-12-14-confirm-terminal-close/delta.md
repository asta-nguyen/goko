# Delta

Merged into docs/llm/: 2026-12-14

## MODIFIED Requirements

### RNC-session-actions

Previously: Close pane began shutdown without confirmation for shell sessions.

Baseline:

````md
### RNC-session-actions

The system SHALL make the controls strip's buttons drive the daemon: Stop
ends the selected session without removing its pane; Close pane starts the
stop-then-delete lifecycle for that pane. When the session is deleted, the
app removes its metadata and collapses the pane or removes its now-empty tab.

#### Scenario: stop a running session

- GIVEN the selected session's state is `Running`
- WHEN Stop is pressed
- THEN `session.stop` is sent and the badge/elapsed update when the daemon reports the new state

#### Scenario: close the selected pane

- GIVEN the selected session is open in a terminal pane
- WHEN Close pane is pressed
- THEN the session is stopped if needed and deleted, its metadata is removed, and the pane disappears

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/sessions.rs`, `crates/app-core/src/store.rs`
````

Replacement:

````md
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
````
