# Delta

Merged into docs/llm/: 2026-12-07

Issue: 36
Approved: 2026-12-07 — reveal changed files in Files and move entries within the checkout by folder picker or internal drag and drop, without overwriting or losing drafts
Approved follow-up: 2026-12-07 — keep parent and child folders individually selectable, add a checkout-root drop target, and organise tree actions separately from content search

## ADDED Requirements

### RNE-file-move

Page: `docs/llm/domains/rune-editor.md`
Search: checked the RNE domain; it has no requirement for moving files or folders.

Requirement:

````md
### RNE-file-move

The system SHALL let the user move a file or folder without renaming it by choosing `Move…` in the row menu or Files actions menu and picking a destination folder, or by dragging it onto a highlighted folder or the pinned checkout root in Files in the same checkout, without staging changes or replacing an existing destination.

#### Scenario: Move to a folder

- GIVEN a file or folder in Files and an available destination folder inside the same checkout
- WHEN the user selects the destination in the picker or drops the entry onto its highlighted row
- THEN Files reloads and selects the new path, and Changes reloads for a Git checkout without changing the index

#### Scenario: Move a folder up or out to the root

- GIVEN a folder is nested in the checkout, even as its parent's only child folder
- WHEN the user drags its own row onto an ancestor other than the current parent, or onto the pinned checkout root
- THEN the folder moves to that location at the same level as the destination's existing children
- AND the old parent remains visible in the current Files tree even if it is now empty

#### Scenario: A protected or invalid move

- GIVEN the entry contains an unsaved draft or a registered project root, the destination is occupied or outside the checkout, or the user targets the folder itself or one of its descendants
- WHEN the user attempts to move the entry
- THEN no path is changed and no draft is discarded

#### Scenario: The move is cancelled

- GIVEN the folder picker or an internal drag is active
- WHEN the user cancels, drops outside a valid folder, or switches checkout before the operation is submitted
- THEN no move is sent to the worker

Evidence: `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/backend/apply.rs`, `crates/app-core/src/git_view.rs`
````

### RNE-reveal-changed-file

Page: `docs/llm/domains/rune-editor.md`
Search: checked the RNE domain; Open File opens the editing surface rather than selecting the path in the Files tree.

Requirement:

````md
### RNE-reveal-changed-file

The system SHALL offer `Open in Files` on non-conflict Changes rows whose path exists in the working tree, selecting that exact path in the Files tree without opening a document or discarding an unsaved draft.

#### Scenario: Find a changed path in Files

- GIVEN a normal changed-file row names a file still present in the current checkout
- WHEN the user chooses `Open in Files`
- THEN Files shows the tree, expands the path's parents, and selects the file without opening a tab or changing existing draft text

#### Scenario: Conflict actions remain separate

- GIVEN a changed-file row is conflicted or only names a removed file
- WHEN the user opens its context menu
- THEN `Open in Files` is not offered, and the existing `Open File` and applicable conflict actions remain

Evidence: `apps/rune/src/editor/changes.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/backend/apply.rs`
````
