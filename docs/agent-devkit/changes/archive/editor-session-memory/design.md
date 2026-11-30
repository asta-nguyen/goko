# Editor session memory

## Goal

Make the editor reopen where the user left it: the last project+checkout, the
active section, and the open tabs — across app launches and when switching
between checkouts. When entering Editor from a terminal in a different
registered checkout, show that terminal's checkout without losing the previous
checkout's tabs or an unsaved draft.

## Scope

In scope:

- A `goko.editor.session` settings document holding the last checkout and, per
  checkout, the active section plus the open tab paths and active tab.
- Restoring that document on the first Editor entry when the editor has no
  checkout, and after every checkout switch for the target checkout.
- A debounced write-behind save on the settings lane, retried on failure and
  flushed before quit.
- Per-checkout tab memory inside one app session and across launches.
- Entering Editor from Terminal selects the focused pane's registered
  project+checkout, after the existing Save/Discard/Cancel draft guard. Clean
  tabs from the previous checkout remain available through per-checkout memory.

Out of scope:

- Unsaved buffers, undo history, caret/scroll positions, find query, Markdown
  preview toggle and dirty state are never serialized; restored files are read
  from disk.
- Split editor panes, command palette, replace, diagnostics and completion.
- Terminal tab restore, draft-guard decisions, and ordinary Editor project
  picker semantics remain unchanged. A terminal's raw cwd alone never grants
  access to an unregistered checkout.

## Behavior

### Session document

The settings key is `goko.editor.session`. Its value is a JSON object:

```json
{
  "version": 1,
  "last": "<project id>\u001f<checkout path>",
  "checkouts": {
    "<project id>\u001f<checkout path>": {
      "section": "Files",
      "tabs": ["src/a.rs", "README.md"],
      "active": "src/a.rs",
      "saved_at": 1795840322000
    }
  }
}
```

- The checkout key is the editor's existing `checkout_key` form:
  `project_id` + `\u{1f}` + the checkout path as committed by
  `select_checkout`.
- `section` is the `Section` label (`Files`, `Changes`, `History`, `Stashes`,
  `Servers`); an unknown or missing label falls back to the current default.
- `tabs` is the open order, deduplicated, clean paths only. `active` is the
  active document's path, or `null`.
- Caps: at most 20 checkouts, at most 50 tab paths per checkout, and a serialized
  document of at most 64 KiB. When a cap is exceeded, the oldest `saved_at`
  entries are dropped first, then the oldest tab paths; `last` is preserved while
  it still exists in `checkouts`. Paths longer than 1024 bytes are not stored.
- A malformed, oversized or unknown-version document reads as an empty session;
  it is never treated as an error the user must resolve.

### Restore on the first Editor entry

- The document is read on the settings lane at startup, but no Git or file job
  is issued until the Editor view is first entered.
- If the view switch starts from Terminal with a focused pane whose session
  resolves to a registered project root or listed worktree, that checkout wins
  over both the saved `last` checkout and the Editor's previous checkout. Resolve
  the session through its existing project/worktree association, not the
  possibly stale sidebar highlight or an arbitrary cwd. Wait for a pending
  worktree list rather than opening a project's root for a worktree session.
  Revalidate the target before committing it through `select_checkout`.
- Capture the focused session's project and cwd when the Editor button is
  pressed; if its worktree list is pending, resolve and validate the checkout
  from that snapshot after the reply, not from a later terminal focus or cwd.
  A dirty draft in the
  outgoing checkout raises the existing Save/Discard/Cancel guard before the
  view or checkout changes: Cancel keeps Terminal, the old checkout and every
  draft; Save/Discard resumes the captured target. A clean outgoing checkout
  remembers its tabs and section; a same-checkout selection is a no-op for
  checkout state, while the existing view-switch guard still applies.
- If a focused session has no valid registered checkout, keep the Editor's
  existing checkout (or empty state) and show a notice instead of silently
  substituting an unrelated saved checkout. With no focused terminal session,
  the saved-last restore below still applies.
- When the Editor is entered with no checkout selected and no focused
  terminal session:
  - Decode `last`. Ignore it when the project is no longer registered, the
    project is missing, or the checkout path is neither the project root nor a
    path in that project's loaded worktree list.
  - If the project's worktree list has not loaded yet, wait for its
    `Req::Worktrees` reply and retry once; if that reply has no matching path,
    skip the restore.
  - On a valid selection, commit it through `select_checkout`, apply the saved
    section, and restore the saved tabs. The commit records
    `active_workspace` exactly as a sidebar row press does.
  - An invalid or vanished selection leaves the editor on its empty state and
    keeps the document untouched.
- Entering Editor without a valid focused terminal checkout never overrides an
  already selected Editor checkout.

### Per-checkout memory

- `select_checkout` and `clear_checkout` first remember the outgoing checkout's
  current section, open order and active path (clean tabs only; the draft guard
  has already resolved any dirty tab), then clear the documents and tabs as
  today.
- After committing the target checkout, `select_checkout` applies that
  checkout's saved section when one exists and starts restoring its tab paths.
  With no saved entry the current defaults stay: Changes for a Git checkout,
  Files for a folder project.
- A folder project keeps its saved section if one exists; otherwise it keeps
  today's Files default.

### Restoring tabs

- Tabs are restored one at a time through the existing `Req::File` read, because
  `EditorState.doc_load` carries a single in-flight token. Each installed
  document parks the previous one as a tab.
- After the last path installs, the saved active path activates when it is open;
  otherwise the last installed tab stays active.
- A user navigation (open another file, switch/close tab, switch checkout or
  section, switch view) cancels the remaining queue; the user's navigation wins.
- A missing, binary or non-UTF-8 path installs the existing read-only state; it
  is not an error. A duplicate path is installed once.
- If the backend queue refuses a restore read, the remaining queue is dropped
  with the existing queue-full notice.

### Saving

- The document is derived from live state on the app poll and written through
  the settings lane only when it differs from the last acknowledged write, using
  the same write-behind and retry shape as `rune.tabs`.
- A failed or refused write keeps the in-memory session, retries later, and
  never blocks the UI.
- Quit queues the newest snapshot behind any in-flight write before the worker
  drains.
- Dirty buffers are never written; a crash or forced quit can still lose
  unsaved edits, exactly as today.

## Edge cases

- Saved project unregistered or vanished: skip the restore, keep the document.
- Saved worktree pruned or moved: skip the restore; do not fall back to the
  project root (that would open a different checkout than the user left).
- Saved path is the project root but the project is marked missing: skip.
- Malformed, truncated, oversized or unknown-version JSON: empty session.
- More than 20 checkouts or 50 tabs: trim oldest entries, then oldest tabs;
  keep the document under 64 KiB.
- Active path not in the restored tabs (closed, trimmed or renamed): activate the
  last restored tab.
- Restore read lands after the user opened another file: the restore queue is
  cancelled; no late file steals focus.
- Switching checkout during a restore: cancel the old queue; remember only the
  tabs that had installed.
- A dirty tab at checkout switch: the existing draft guard runs first; Cancel
  keeps everything, Save/Discard stores only the clean path set.
- Folder project: a saved Files section restores; with no saved section the
  existing Files default applies.
- `__unassigned__`, mock project ids and paths outside the project never
  restore.
- Two checkouts of the same project keep separate tab sets because the key
  includes the path.
- A terminal session whose registered project/worktree is removed while a
  guard or worktree read is pending cannot switch the Editor; retain its
  checkout and draft, with a notice naming the unavailable target.
- Switching terminal tabs while the guard is open does not redirect a
  previously approved target. The next intentional Editor entry may choose
  the newly focused terminal.

## Interfaces

- New module `apps/rune/src/editor/session.rs`:
  - `SESSION_KEY: &str = "goko.editor.session"`.
  - `SessionDoc`, `CheckoutSession`, `RestoreQueue` data types.
  - `decode_key(&str) -> Option<(&str, &str)>`, `parse(&str) -> SessionDoc`,
    `snapshot(&EditorState) -> Option<String>` (serialize + trim).
  - `remember_checkout(&mut EditorState)`, `restore_checkout(&mut EditorState)`,
    `restore_on_enter(&mut State, &mut Tx)`, `advance_restore(&mut EditorState)`,
    `cancel_restore(&mut EditorState)`.
  - `save_if_changed(&mut EditorState, now: f64)`, `queue_save(&mut EditorState)`,
    `save_finished(&mut EditorState, ok: bool)`.
- `EditorState` gains the loaded document, the restore queue, the last
  acknowledged/pending snapshots and the retry deadline.
- Uses the existing `Req::GetSetting`/`Req::SetSetting` jobs; no new `Req`
  variant and no database schema change.
- `select_checkout`/`clear_checkout` call the remember/restore helpers before and
  after their existing cache resets.
- `SetView(Editor)` calls `restore_on_enter` after the existing view-switch
  handling when no valid terminal target exists. The Terminal-to-Editor
  navigation captures the focused session's registered checkout and routes
  checkout selection plus view switch through one draft guard.
- `apps/rune/src/chrome.rs` passes that navigation from the Editor segment;
  `apps/rune/src/sessions.rs::session_workspace` and
  `apps/rune/src/panes.rs::focused_session_key` identify the focused pane.
  Project/worktree validation stays on the existing editor worker lane.
- `apply.rs`'s `Req::File` success arm advances the restore queue after
  `install_doc`.
- `main.rs` setup reads the key; the poll calls `save_if_changed`; `on_quit`
  calls `queue_save`.

## Verification

- Unit tests in `editor/session.rs`: JSON round-trip, malformed/unknown-version
  input, 20-checkout and 50-tab trims, 64 KiB cap, key decode, active-path
  fallback.
- Navigation tests: switching checkout remembers the old set and restores the
  target set; same-key selection is a no-op; `clear_checkout` remembers.
- View tests: a saved document restores checkout, section and tabs on first
  Editor entry without a focused terminal; a terminal tab click alone does
  not move the Editor, but pressing Editor selects the terminal's registered
  checkout and A→B→A restores clean tabs; a dirty B prompts, Cancel preserves
  B, and Save/Discard selects A; an invalid checkout leaves the current or
  empty state; a user open during restore cancels the queue.
- `cargo test --workspace`, `cargo fmt --all -- --check`,
  `cargo clippy --workspace -- -D warnings`.
- Real app with a temporary `GOKO_HOME`: open two files in worktree B, switch
  to a terminal in worktree A and press Editor; A opens, and switching back to
  B restores its clean tabs. Repeat with a dirty B and Cancel to confirm no
  checkout or draft changes. Quit and relaunch without a focused terminal;
  the saved Editor checkout and tabs restore.
- Wiki: merge the delta, update the Rune editor page's implementation and test
  prose, and pass the `document-wiki` validator.

## Related context

- [Rune editor](../../../../llm/domains/rune-editor.md) — current tabs, sections,
  checkout selection and the explicit statement that open drafts and the current
  section are not restored across launches.
- [Rune chrome](../../../../llm/domains/rune-chrome.md) — sidebar project/worktree
  row presses, terminal panes and the `active_workspace` highlight.
