# Delta

## ADDED Requirements

### RNC-sidebar-workers

Page: `docs/llm/domains/rune-chrome.md`
Search: checked every page with prefix RNC; no existing requirement covers sub-agent or worker lines under a session row.

Requirement:

````md
### RNC-sidebar-workers

The system SHALL show, under a sidebar session row whose Claude Code process is running worker agents, one display-only line per running worker carrying that worker's description, at most six lines with the sixth reading `+N more` when more are running, where a worker is running while its transcript was modified within the last 10 minutes and its last assistant record is neither an `end_turn` reply nor a `SubagentHandback` tool call.

#### Scenario: workers running

- GIVEN a running session whose Claude Code process has three workers still working
- WHEN the two-second sub-agent scan completes
- THEN three lines with the workers' descriptions render under the session row, oldest first, and the session row keeps its height, label and actions

#### Scenario: worker finished

- GIVEN a worker line is shown
- WHEN the worker hands back or ends its turn
- THEN its line is gone after the next scan

#### Scenario: more than six workers

- GIVEN eight workers are running under one session
- WHEN the sidebar renders
- THEN five worker lines and a sixth line reading `+3 more` render

#### Scenario: lines are display-only

- GIVEN worker lines are shown under a session row
- WHEN the user walks the sidebar rows with the keyboard or presses a worker line
- THEN the walk visits the same rows as without workers and the press does nothing

Evidence: `crates/app-core/src/subagents.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/sessions.rs`, `apps/rune/src/editor/backend.rs`
````
