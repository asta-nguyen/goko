# Delta

Merged into docs/llm/: 2026-12-07

Approved: 2026-12-07 — scope Terminal tabs to the active project, keep standalone tabs when no project is active, and show the focused pane's agent icon beside the tab title.

## ADDED Requirements

### RNC-terminal-tab-icons

Page: `docs/llm/domains/rune-chrome.md`
Search: checked the Rune chrome requirements; none covers agent icons in terminal tabs.

Requirement:

````md
### RNC-terminal-tab-icons

The system SHALL show the focused pane's agent icon beside each terminal tab title using the sidebar's agent glyphs, without replacing the title or adding a focus target.

#### Scenario: split tab changes focused agent

- GIVEN a tab has a Devin pane and a shell pane
- WHEN focus moves from the Devin pane to the shell pane
- THEN the tab shows the shell glyph instead of the Devin mark and keeps its title

Evidence: `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/theme.rs`
````

## MODIFIED Requirements

### RNC-project-terminals

Previously: without an active project in the selected workspace, the tab strip included sessions from every project in that workspace.

Baseline:

````md
### RNC-project-terminals

The system SHALL show only the active project's session rows and terminal tabs, including its worktrees, remember its active tab in memory, preserve other projects' running sessions and tab layouts, and apply numbered tab shortcuts to the visible tabs; without an active project the existing unfiltered view remains available.

#### Scenario: switch projects and return

- GIVEN projects A and B have open tabs and A is active
- WHEN B is selected through the sidebar, editor picker or Project Map, then A is selected again
- THEN each selection shows only that project's sessions and tabs and restores its remembered tab and pane without stopping or deleting other sessions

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

Evidence: `apps/rune/src/panes.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/main.rs`
````

Replacement:

````md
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
````
