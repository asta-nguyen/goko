# Delta

Merged into docs/llm/: 2026-11-30

## ADDED Requirements

### RNE-editor-session

Page: `docs/llm/domains/rune-editor.md`
Search: checked every page with prefix RNE; no existing requirement covers
restoring the editor's checkout, section or open tabs across launches or per
checkout.

Requirement:

````md
### RNE-editor-session

The system SHALL persist the editor's last project+checkout, active section and open tab paths (clean tabs only) in the `goko.editor.session` settings document, restore them on the first Editor entry without a focused terminal session when the editor has no checkout and the saved project+checkout is still registered as the project root or a listed worktree, skip a vanished or invalid selection without clearing the document, and remember each checkout's section and tab set so selecting that checkout again restores it.

#### Scenario: Relaunch restores the editor

- GIVEN the editor was on a registered checkout with section History and two clean tabs
- WHEN the app restarts and the user first opens the Editor without a focused terminal
- THEN that checkout, History, and both tabs restore with the saved active tab active, and file text is read from disk

#### Scenario: Invalid checkout is skipped

- GIVEN the saved checkout's project is unregistered or its path is no longer the project root or a listed worktree
- WHEN the Editor is first entered
- THEN the editor stays on its empty state and the saved document is kept

#### Scenario: Switch checkout and back

- GIVEN checkout A has two tabs open and checkout B has one
- WHEN the user selects B and then A again
- THEN A's two tabs and active tab return, and B's tab set is kept for its next selection

#### Scenario: Focused terminal wins over the saved editor

- GIVEN the saved editor checkout is B and the focused terminal pane belongs to registered checkout A
- WHEN the user enters Editor from Terminal
- THEN Editor selects A after the draft guard and remembers B's clean tabs for a later return

#### Scenario: Only clean paths persist

- GIVEN a tab has unsaved edits
- WHEN the session document is written
- THEN that dirty tab's path and buffer are not stored; other clean tab paths may be stored, but no undo history, caret, scroll or find query is stored

#### Scenario: Restore yields to the user

- GIVEN a tab restore is in progress
- WHEN the user opens another file or switches checkout
- THEN the remaining restore queue is cancelled and the user's navigation wins

Evidence: `apps/rune/src/editor/session.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/editor/state.rs`, `apps/rune/src/main.rs`
````

## MODIFIED Requirements

### RNE-sidebar-sync

Previously: entering Editor never changed its checkout in response to a terminal session, tab or pane.

Baseline:

````md
### RNE-sidebar-sync

The system SHALL keep the chrome sidebar's project and worktree row presses and the editor's checkout selection in sync — every press commits that exact registered project root or listed worktree as the editor's project+checkout through the draft-guarded `SelectCheckout` path and records it as `active_workspace` only after the guard passes, so a cancelled or failed navigation restores the previous project, checkout, highlight, and draft — while entering the Editor view never derives the editor's checkout from `active_workspace`: a terminal session, tab or pane press may move the sidebar highlight, but the editor keeps its own checkout, open tabs and drafts, and a project switch that drops the checkout clears the committed workspace so no stale row stays highlighted.

#### Scenario: Sidebar row commits the editor checkout

- GIVEN the editor is committed to one project and checkout
- WHEN a project root or worktree row is pressed, in any view
- THEN `SelectCheckout` commits that exact registered project+checkout through the draft guard and the sidebar highlight matches it

#### Scenario: A terminal does not move the editor

- GIVEN the editor is on checkout A with a file open and `active_workspace` names checkout B after a terminal tab, session or pane press
- WHEN the user switches to the Editor view
- THEN the editor still shows checkout A with its open tab and find state, and the sidebar highlight stays on B

#### Scenario: No checkout derived on entry

- GIVEN the editor has no selected checkout and `active_workspace` names a registered checkout
- WHEN the Editor view opens
- THEN the view switches but no project or checkout is selected

#### Scenario: Guarded row press

- GIVEN the editor has a dirty draft
- WHEN a project or worktree row is pressed and the user chooses Cancel
- THEN project, checkout, highlight and draft are all unchanged; Discard or a landed Save commits the pending selection instead

Evidence: `apps/rune/src/editor/navigation.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/main.rs`
````

Replacement:

````md
### RNE-sidebar-sync

The system SHALL commit a project or worktree sidebar row to the editor's checkout through draft-guarded navigation, and, when entering Editor from Terminal, select the focused pane's still-registered project root or listed worktree instead of an unrelated previous Editor checkout; a checkout change must guard every dirty tab before either the view or checkout changes, remember the outgoing clean tabs by checkout, and never derive an Editor checkout from a stale sidebar highlight or an unregistered terminal.

#### Scenario: Sidebar row commits the editor checkout

- GIVEN the editor is committed to one project and checkout
- WHEN a project root or worktree row is pressed, in any view
- THEN `SelectCheckout` commits that exact registered project+checkout through the draft guard and the sidebar highlight matches it

#### Scenario: Editor follows the focused terminal

- GIVEN Editor has clean tabs in checkout B and the focused terminal pane belongs to registered checkout A
- WHEN the user presses Editor
- THEN Editor shows checkout A, while B's tab set remains available when B is selected again

#### Scenario: A dirty draft holds the view switch

- GIVEN Editor has an unsaved draft in checkout B and the focused terminal belongs to checkout A
- WHEN the user presses Editor and chooses Cancel
- THEN Terminal stays open, Editor remains on B, and the draft is unchanged; Save or Discard switches to A after the decision

#### Scenario: Unregistered terminal is not a checkout

- GIVEN the focused terminal has no registered project or its worktree disappeared
- WHEN the user presses Editor
- THEN Editor keeps its previous checkout or empty state, shows a notice, and never opens a different checkout in its place

#### Scenario: Guarded row press

- GIVEN the editor has a dirty draft
- WHEN a project or worktree row is pressed and the user chooses Cancel
- THEN project, checkout, highlight and draft are all unchanged; Discard or a landed Save commits the pending selection instead

Evidence: `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/session.rs`, `apps/rune/src/sidebar.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/data.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`
````

### RNE-editor-tabs

Previously: a checkout switch closed every tab and the tab set was not remembered.

Baseline:

````md
### RNE-editor-tabs

The system SHALL keep the files opened from the current checkout as tabs over the editor pane — each holding its own unsaved buffer, undo history and caret, opened by every existing open-file route without a dialog, switched by click, by `⌘⌥→`/`⌘⌥←` in tab order (`Ctrl+PageDown`/`Ctrl+PageUp` off macOS) or by `⌃Tab` to the most recently used tab, closed by its × button or `⌘W`, showing the file name (with its directory when names collide) and a dirty marker, and all closed together on checkout change.

#### Scenario: Edit, switch away and back

- GIVEN a file is open with unsaved edits
- WHEN the user opens a second file and then clicks the first tab
- THEN the first file shows its unsaved text, caret and undo history

#### Scenario: Close a dirty tab

- GIVEN the active tab has unsaved edits
- WHEN the user presses its × button
- THEN the Save/Discard/Cancel guard names that file, and Cancel keeps the tab open

#### Scenario: Back to the most recent tab

- GIVEN three tabs are open and the user moved from the second to the third
- WHEN the user presses `⌃Tab` twice
- THEN the second tab activates and then the third again

Evidence: `apps/rune/src/editor/tabs.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/keyboard.rs`, `apps/rune/src/editor/state.rs`
````

Replacement:

````md
### RNE-editor-tabs

The system SHALL keep the files opened from the current checkout as tabs over the editor pane — each holding its own unsaved buffer, undo history and caret, opened by every existing open-file route without a dialog, switched by click, by `⌘⌥→`/`⌘⌥←` in tab order (`Ctrl+PageDown`/`Ctrl+PageUp` off macOS) or by `⌃Tab` to the most recently used tab, closed by its × button or `⌘W`, showing the file name (with its directory when names collide) and a dirty marker, and remembered per checkout by clean path so selecting that checkout again restores its tab set from disk, while a checkout switch still raises the one draft guard for every dirty tab and remembered paths update when tabs close or a restore is interrupted.

#### Scenario: Edit, switch away and back

- GIVEN a file is open with unsaved edits
- WHEN the user opens a second file and then clicks the first tab
- THEN the first file shows its unsaved text, caret and undo history

#### Scenario: Close a dirty tab

- GIVEN the active tab has unsaved edits
- WHEN the user presses its × button
- THEN the Save/Discard/Cancel guard names that file, and Cancel keeps the tab open

#### Scenario: Back to the most recent tab

- GIVEN three tabs are open and the user moved from the second to the third
- WHEN the user presses `⌃Tab` twice
- THEN the second tab activates and then the third again

#### Scenario: Switch checkout and back

- GIVEN checkout A has two tabs open
- WHEN the user selects checkout B and then A again
- THEN A's two tabs return with their clean text re-read from disk

Evidence: `apps/rune/src/editor/tabs.rs`, `apps/rune/src/editor/session.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/keyboard.rs`, `apps/rune/src/editor/state.rs`
````
