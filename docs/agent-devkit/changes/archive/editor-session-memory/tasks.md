# Editor session memory tasks

## Design

[Editor session memory](design.md)

## Global Constraints

- The settings key is `goko.editor.session`; its JSON is at most 64 KiB, at
  most 20 checkouts, at most 50 tab paths per checkout, and each path is at
  most 1024 bytes.
- Only clean tab paths are stored. Buffers, undo history, caret/scroll, find
  query, Markdown preview and dirty state are never serialized.
- Restore runs on the first Editor entry without a focused terminal
  only when the editor has no checkout, and after each checkout switch for the
  target checkout. It never runs at launch while Terminal is showing. An
  Editor switch from Terminal instead selects its focused pane's registered
  checkout, not a stale `active_workspace` highlight or arbitrary cwd.
- An unregistered project, a missing project or a path that is neither the
  project root nor a listed worktree is skipped; the saved document is kept.
- Settings reads and writes stay on the worker lane; no SQLite or filesystem
  call runs on the UI thread for validation.
- A dirty outgoing checkout raises the existing Save/Discard/Cancel guard
  before both the view and checkout change; Cancel preserves the old view,
  checkout and draft. The target is captured when Editor is pressed.
- A restore queue yields to any user navigation; no late file may steal focus.
- No new dependency: `serde_json` is already used by the workspace.

## Impact map

Entry: `apps/rune/src/chrome.rs::switch_item` (Editor from Terminal), `apps/rune/src/editor/navigation.rs::select_checkout` and the `SetView(Editor)` arm of `apps/rune/src/editor/navigation.rs::apply`

Flow: sidebar/picker `SelectCheckout` or first Editor entry → `select_checkout` → `session::remember_checkout`/`restore_checkout` → `Req::File` (worker) → `apply_reply` → `install_doc` → tabs; Terminal Editor button → focused pane's session → `session_workspace` → validate registered project/worktree → one guarded view+checkout navigation → `select_checkout` → remembered tabs; startup `Req::GetSetting` → session document; poll/quit `Req::SetSetting`

State changes: `goko.db` settings row `goko.editor.session` (JSON, no schema migration); in-memory `EditorState.session`, restore queue, guarded target and save bookkeeping

External effects: settings-store reads/writes on the worker lane; file reads for restored tabs; no Git writes

Change candidates: `apps/rune/src/editor/session.rs` (new), `apps/rune/src/editor/state.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/editor/backend/apply.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/main.rs`, `apps/rune/src/editor/mod.rs`, `apps/rune/src/view_tests.rs`, `docs/llm/domains/rune-editor.md`

Verification: `cargo test -p goko-rune`, `cargo test --workspace`, `cargo fmt --all -- --check`, `cargo clippy --workspace -- -D warnings`, plus the real-app check in the design

Verified at: 38b3e07dca12d89e1dda2633560eccfdbb231ede

## Tasks

### Task 1 — Session document model and caps

Files: `apps/rune/src/editor/session.rs::SessionDoc`, `apps/rune/src/editor/session.rs::CheckoutSession`, `apps/rune/src/editor/session.rs::parse`, `apps/rune/src/editor/session.rs::snapshot`, `apps/rune/src/editor/session.rs::decode_key`, `apps/rune/src/editor/mod.rs`

Interfaces: consumes `Section` and `checkout_key` from `editor/state.rs`; produces `SESSION_KEY`, `SessionDoc`, `CheckoutSession`, `parse`, `snapshot` and `decode_key` for tasks 2–5.

Change: add the versioned JSON document, the `project_id\u{1f}path` key encode/decode, a 20-checkout/50-tab/64 KiB trim that drops the oldest `saved_at` entries first and then the oldest tab paths, the 1024-byte path cap, and an empty-session fallback for malformed, truncated, oversized or unknown-version input.

Verify: unit tests in `session.rs` cover JSON round-trip, malformed/unknown-version input, checkout trim, tab trim, the 64 KiB cap, key decode, and a path over 1024 bytes being dropped.

Progress: done
Result: `cargo test -p goko-rune editor::session::tests` — 3 passed; `cargo fmt --check` passed.

### Task 2 — Load, save and retry on the settings lane

Files: `apps/rune/src/editor/state.rs::EditorState`, `apps/rune/src/editor/session.rs::save_if_changed`, `apps/rune/src/editor/session.rs::queue_save`, `apps/rune/src/editor/session.rs::save_finished`, `apps/rune/src/main.rs::setup`, `apps/rune/src/main.rs::apply_reply`, `apps/rune/src/main.rs::poll`, `apps/rune/src/main.rs::on_quit`

Interfaces: consumes the Task 1 document and `Req::GetSetting`/`Req::SetSetting`; produces the loaded document, the last acknowledged/pending snapshot and the retry deadline used by tasks 3–5.

Change: read `goko.editor.session` in setup; parse its reply into `EditorState`; write a changed snapshot through the settings lane on the poll with a retry deadline after a refusal or failure; queue the newest snapshot before quit; keep the in-memory state when a write fails.

Verify: unit tests for a first save, a no-change save that sends nothing, a failed save that retries later, and a refused queue that keeps the snapshot; a view test that a `GetSetting` reply loads the document and a `SetSetting` reply acknowledges it.

Progress: done
Result: `cargo test -p goko-rune editor::session::tests` — 5 passed; refused save and late settings load retained live state; `cargo fmt --check` passed.

### Task 3 — Remember and restore per checkout

Files: `apps/rune/src/editor/navigation.rs::select_checkout`, `apps/rune/src/editor/navigation.rs::clear_checkout`, `apps/rune/src/editor/session.rs::remember_checkout`, `apps/rune/src/editor/session.rs::restore_checkout`, `apps/rune/src/editor/session.rs::apply_section`

Interfaces: consumes the loaded document and the live `EditorState.doc`/`tabs`/`section`; produces the outgoing checkout's saved entry, the target checkout's restored section, and the restore queue consumed by Task 4.

Change: before a checkout's caches and tabs are cleared, store its section, open order and active path (clean tabs only); after the target checkout commits, apply its saved section when present and start its tab restore; a same-key selection stays a no-op; `clear_checkout` remembers the outgoing set too.

Verify: navigation tests show A→B→A restores A's tabs and section, B's set is kept for its next selection, `clear_checkout` remembers, a same-key selection changes nothing, and a dirty tab still goes through the draft guard before anything is stored.

Progress: done
Result: `cargo test -p goko-rune checkout_change_remembers_clean_tabs_and_restores_their_section` — passed; existing dirty-draft guard remains in `navigate`; `cargo fmt --check` passed.

### Task 4 — Sequential tab restore and cancellation

Files: `apps/rune/src/editor/session.rs::RestoreQueue`, `apps/rune/src/editor/session.rs::advance_restore`, `apps/rune/src/editor/session.rs::cancel_restore`, `apps/rune/src/editor/backend/apply.rs` (`Req::File` success arm), `apps/rune/src/editor/navigation.rs::navigate`, `apps/rune/src/editor/files.rs::request_doc_load`

Interfaces: consumes the restore queue from Task 3; produces installed tabs, the saved active tab activation, and a cancelled queue on user navigation.

Change: restore one path at a time through `request_doc_load` because `doc_load` holds one token; advance after the matching `Req::File` reply installs; activate the saved active path when it is open, else keep the last installed tab; cancel the remaining queue on any user navigation; install a missing/binary path as its existing read-only state; install a duplicate path once; drop the queue with the existing queue-full notice when a read is refused.

Verify: unit tests with scripted replies cover restore order, active-path fallback, cancellation on a user open, duplicate paths, a missing file, and a refused queue; the queue sends exactly one `Req::File` at a time.

Progress: done
Result: `cargo test -p goko-rune editor::session::tests` — passed (sequential restore, saved active tab/section, cancellation, duplicate/missing/binary tabs, and refused queue); `cargo fmt --check` passed.

### Task 5 — First Editor entry restore with validation

Files: `apps/rune/src/editor/navigation.rs::apply` (`SetView(Editor)` arm), `apps/rune/src/editor/session.rs::restore_on_enter`, `apps/rune/src/editor/backend/apply.rs` (`Req::Projects` and `Req::Worktrees` arms), `apps/rune/src/main.rs::apply_reply` (`GetSetting` for the session key)

Interfaces: consumes the loaded document, the registered project list and the project's worktree list; produces a committed `select_checkout` plus the Task 3 restore, or no change on an invalid selection.

Change: on the first Editor entry without a focused terminal session and with no Editor checkout, decode `last`; ignore an unregistered project, a missing project, or a path that is neither the root nor a listed worktree; wait for the project's worktree list when it has not loaded and retry on its reply; commit a valid selection through `select_checkout`; never override an already-selected checkout in this fallback; issue no Git or file job before the Editor entry.

Verify: view tests cover a saved document restoring checkout, section and tabs on the first Editor entry without a focused terminal; an invalid or vanished checkout leaving the empty state with the document kept; a worktree list arriving after the entry restoring then; a terminal tab click alone not moving the restored checkout; and no `Req::File`/Git job before the entry.

Progress: done
Result: `cargo test -p goko-rune editor::session::tests` — passed (deferred in Terminal, valid saved root/worktree restored, vanished skipped); `cargo fmt --check` passed.

### Task 6 — Follow the focused terminal on Editor entry

Files: `apps/rune/src/chrome.rs::switch_item`, `apps/rune/src/editor/navigation.rs::PendingNav`, `apps/rune/src/editor/navigation.rs::navigate`, `apps/rune/src/editor/navigation.rs::apply`, `apps/rune/src/editor/backend/apply.rs` (worktree reply), `apps/rune/src/view_tests.rs`

Interfaces: consumes the focused pane's session from `panes.rs`, its registered project/worktree association from `sessions.rs::session_workspace` and the per-checkout memory from Tasks 3–4; produces one captured, validated Editor-view checkout target after the existing draft guard.

Change: entering Editor from Terminal with a focused session selects its registered root or listed worktree even when Editor previously showed a different checkout; do not use an unrelated `active_workspace` or arbitrary cwd. Capture its session project and cwd on press; if a worktree list is pending, wait rather than opening the root, then resolve and revalidate against the captured values before committing. An unregistered, missing or vanished project/worktree leaves the previous Editor checkout (or empty state) and shows a notice. The existing guard asks Save/Discard/Cancel for an outgoing dirty checkout; Cancel leaves Terminal, B and its draft intact, while Save/Discard switches to A and remembers B's clean tab set. Selecting the same checkout does not reset tabs; the existing view-switch guard and other view switches keep their current behavior.

Verify: first reproduce the existing Editor-B-after-Terminal-A case with a failing view test, then confirm A opens when Editor is pressed; B→A→B restores clean tabs, Cancel keeps the old view and draft, Save/Discard selects the captured target, a tab focus change during the guard cannot retarget it, a pending worktree list cannot choose the root prematurely, an unregistered/missing target never switches, and the existing sidebar-row and Settings navigation tests still pass.

Progress: done
Result: Failing view test reproduced B-after-Terminal-A; `cargo test -p goko-rune` and `cargo test --workspace` passed (1,106 Rune tests). Focused A, guarded B draft, delayed worktree list, captured target across focus changes and vanished-target refusal passed.

### Task 7 — Merge the wiki delta and update the editor page

Files: `docs/llm/domains/rune-editor.md`, `docs/agent-devkit/changes/editor-session-memory/delta.md`

Interfaces: consumes the implemented behavior and the approved delta; produces the merged `RNE-editor-session`, `RNE-sidebar-sync` and `RNE-editor-tabs` blocks, the updated implementation and test prose, and the merge marker.

Change: merge the ADDED and MODIFIED requirement blocks into the Rune editor page, replace the "Open drafts and the current section are not restored across launches" prose with the new behavior, document that entering Editor from a registered Terminal checkout follows it after the draft guard, add the new test coverage to the page's test inventory, and add the `Merged into docs/llm/: <date>` marker to the delta.

Verify: `node "<document-wiki-skill-directory>/scripts/validate-llm-wiki.mjs" "<repo root>"` reports 0 errors and 0 warnings; `git diff --check` is clean; every changed claim matches the current source and tests.

Progress: done
Result: Three requirement blocks match the approved delta; wiki validator passed (0 errors, 0 warnings) and `git diff --check HEAD` passed.

## Files inspected, no change

- `apps/rune/src/editor/tabs.rs` — tab order/parked-document invariants; the session stores paths only.
- `apps/rune/src/editor/draft.rs` — dirty/save semantics; no buffer is serialized.
- `apps/rune/src/editor/workspace.rs` — section rendering and the empty state; no change.
- `apps/rune/src/editor/backend.rs` — `install_doc` and tab activation; the reply hook lives in `apply.rs`.
- `apps/rune/src/panes.rs` — the `rune.tabs` write-behind/retry pattern reused for the session document.
- `crates/app-core/src/store.rs` — `settings` table read/write; no schema change.
- `docs/llm/domains/rune-chrome.md` — sidebar/`active_workspace` behavior read as context; no change.

## Approval Gate

Status: approved

## Decision Log

- 2026-11-30: User selected "Theo terminal A" for the Editor button:
  enter the focused terminal's registered checkout, guard dirty drafts with
  Save/Discard/Cancel, and remember clean tabs per checkout. The former
  no-terminal-derived-checkout rule conflicts with this choice.
- 2026-11-30: User approved the revised design, tasks and delta with
  "fix lẹ đi".
