# Delta

Merged into docs/llm/: 2026-11-28

## ADDED Requirements

### RNE-editor-scroll

Page: `docs/llm/domains/rune-editor.md`
Search: checked every page with prefix RNE; no existing requirement covers a
per-document scroll viewport state.

Requirement:

````md
### RNE-editor-scroll

The system SHALL give every open document its own scroll viewport state — horizontal and vertical offsets — so opening or switching to a document starts at that document's own offset (a fresh document at the top-left, a parked tab at the offset it was left at) and never at the previous document's offset.

#### Scenario: Open a different file

- GIVEN file A is scrolled down in the editor pane
- WHEN file B opens in the same pane
- THEN B shows its own top-left instead of A's offset

#### Scenario: Return to a parked tab

- GIVEN file A was scrolled down before the user switched to file B
- WHEN the user switches back to A
- THEN A returns to its previous offset

#### Scenario: A fresh document starts at the top

- GIVEN a freshly opened document
- WHEN its viewport mounts
- THEN its offset is 0,0

Evidence: `apps/rune/src/editor/code.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/state.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/main.rs`, `apps/rune/src/view_tests.rs`
````
