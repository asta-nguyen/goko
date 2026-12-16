# Delta

Merged into docs/llm/: 2026-12-01

## ADDED Requirements

### RNC-agent-resume

Page: `docs/llm/domains/rune-chrome.md`
Search: Rune chrome and open deltas do not cover exact Stop and Resume for Codex, Devin, OpenCode, or Antigravity; RNC-claude-resume covers Claude only.

Requirement:

````md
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
````

## MODIFIED Requirements

### RNC-controls-bar

Previously: the controls offered Resume only for ended Claude preset panes.

Baseline:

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

Replacement:

````md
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
````
