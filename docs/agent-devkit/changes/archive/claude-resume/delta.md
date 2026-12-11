# Delta

Merged into docs/llm/: 2026-12-01

Approved: 2026-12-01 — Resume the same Claude conversation in the same Goko pane after Stop.

## ADDED Requirements

### RNC-claude-resume

Page: `docs/llm/domains/rune-chrome.md`
Search: checked the Rune chrome requirements and open deltas; no existing requirement resumes a stopped Claude pane.

Requirement:

````md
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
````

## MODIFIED Requirements

### RNC-controls-bar

Previously: the controls always rendered Stop and Close pane for the selected session.

Baseline:

````md
### RNC-controls-bar

The system SHALL render the controls strip only in the Terminal view while a
daemon session is selected. It shows the breadcrumb from `SessionInfo` and
stored `SessionMeta`, the state badge (an activity spinner while the session
works), elapsed time, and Stop and Close pane buttons. Stop is disabled when
the state is not controllable or the daemon is disconnected.

#### Scenario: session selected in Terminal view

- GIVEN `view` is `Terminal` and `selected_session` names a live `SessionView`
- WHEN the view renders
- THEN the strip shows the breadcrumb, badge, elapsed, and both buttons

#### Scenario: no strip in Editor or without a session

- GIVEN `view` is `Editor`, or `selected_session` is `None`
- WHEN the view renders
- THEN the controls strip renders nothing

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/main.rs`
````

Replacement:

````md
### RNC-controls-bar

The system SHALL render the controls strip only in the Terminal view while a
daemon session is selected. It shows the breadcrumb from `SessionInfo` and
stored `SessionMeta`, the state badge (an activity spinner while the session
works), elapsed time, and Close pane beside Stop (Resume for an ended Claude
preset pane). Stop is disabled when the state is not controllable or the
daemon is disconnected.

#### Scenario: session selected in Terminal view

- GIVEN `view` is `Terminal` and `selected_session` names a live `SessionView`
- WHEN the view renders
- THEN the strip shows the breadcrumb, badge, elapsed, and both buttons

#### Scenario: no strip in Editor or without a session

- GIVEN `view` is `Editor`, or `selected_session` is `None`
- WHEN the view renders
- THEN the controls strip renders nothing

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/main.rs`
````
