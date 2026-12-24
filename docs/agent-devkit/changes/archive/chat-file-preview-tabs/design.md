# Chat file preview tabs

## Goal

Clicking a local file link in Goko chat or terminal output opens a read-only file tab beside terminal tabs, as in the supplied reference image, instead of automatically switching to the Editor workspace. The owner can explicitly choose another file action from that tab.

## Scope

- Bot Home and team chat file links already recognized as bare `file:///` URIs or explicit Markdown links; keep HTTP links and worker-report text behavior unchanged.
- Add ephemeral read-only preview tabs to the shared workspace tab strip. Terminal session tabs, terminal layout persistence, and Editor document tabs retain their own state.
- Add a file-tab menu: Open in Editor, Reveal in Finder (the platform file manager elsewhere), Copy Path, Copy Relative Path, and Word Wrap. Wrap starts on and is per tab.
- Keep local file previews inside registered project roots or listed worktrees. Do not add projects, run commands from links, or silently launch files in an external application.
- Recognize local `file:///` links printed in terminal output and open the same preview on click; keep existing web URLs and path-with-line Editor links unchanged. Bot team coordinator remains outside this change.

## Behavior

1. Clicking a chat or terminal-output file URI decodes the local URI and resolves it to one registered project and its root or listed worktree. A successful click opens or focuses one preview tab for that absolute file, immediately beside the current terminal tab in the shared strip. The preview becomes active; clicking a terminal tab restores its live session, and clicking a preview tab restores its file. The Editor segment still opens the full Editor workspace.
2. The preview reads through Goko's existing bounded file-read and checkout validation on a background worker, not on the UI thread. It shows the checkout-relative path, numbered selectable text, and a scrollable monospace view. Word Wrap toggles line wrapping in this preview only. Existing Editor drafts and tabs are not changed by preview navigation.
3. The menu's Open in Editor uses the existing guarded Editor navigation to that registered checkout and file. Reveal in Finder only reveals the selected file; Copy Path and Copy Relative Path place their respective paths on the clipboard. Menu actions do not run automatically when a link appears or is clicked.
4. Preview tabs live for the current app run, not in `rune.tabs` or a database. Closing a tab does not stop a terminal session. Closing the active preview selects the nearest remaining preview, or the previously selected terminal tab when none remain. At most eight preview tabs may remain open; a ninth distinct file produces a notice until one is closed. Clicking an already-open file focuses its tab without creating another.

## Edge cases

- Remote `file://host/...`, malformed escapes, an unregistered path, `..`, a `.git` path, or a symlink escaping the registered checkout cannot open a preview. A failed lookup leaves the current chat or terminal active with a notice; the worker revalidates checkout membership and file containment before reading.
- A missing, unreadable, binary, or non-UTF-8 file shows its reason in the preview rather than pretending to display text. Text above the existing 1 MiB file cap is truncated with an explicit notice; no unbounded read or UI allocation occurs.
- A late file reply cannot resurrect a closed tab or overwrite a newer preview. Switching workspaces or views does not kill a terminal session; returning to the preview restores its tab until close or restart.
- Open in Editor obeys dirty-document Save/Discard/Cancel navigation. Cancelling leaves the preview active and the Editor draft intact. A failed save never silently opens another checkout.
- Word Wrap is a preview display preference, not a change to file bytes or the Editor's code component. Syntax highlighting parity with the Editor, opening arbitrary files outside registered projects, and persistent preview tabs are outside this change.

## Interfaces

- `apps/rune/src/bots/links.rs` keeps URI parsing and registered-checkout resolution, but activates the preview instead of requesting an Editor view switch.
- `apps/rune/src/term.rs` recognizes bare local file URIs in terminal output; `apps/rune/src/panes.rs` sends them through the same validated preview handler. Terminal path-with-line links still open the Editor, and web URLs still open externally.
- Preview state and view own tab identity, read status, text, word wrap, and menu selection; `apps/rune/src/chrome.rs` mixes preview pills into the existing top strip without treating them as terminal `panes::Tab` sessions. The app's view routing renders a preview independently of `View::Terminal` and `View::Editor`.
- The existing editor backend worker validates the registered checkout with `app_core::projects::file_checkout` and reads with `app_core::git_view::file`. A token ties replies to the requesting preview. No daemon protocol, database, or persistence format changes.
- The explicit Open in Editor action routes through the existing validated external-open request and draft guard; the existing file-manager reveal helper is reused for the menu.

## Verification

- Focused URI and worker-report tests: chat bare/Markdown and terminal bare/wrapped paths work, remote and escaped paths do not, and worker reports stay inert.
- App state and view tests: one preview tab per file, active tab switches without stopping a session, close and eight-tab limit, menu copy and wrap, stale worker replies, and dirty Editor guard.
- Run `cargo build --workspace`, `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, and `git diff --check`. Click the example file link in a native Goko Dev bundle using an isolated `GOKO_DEV_ROOT` and check the file tab and terminal tab through the accessibility tree.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md)
- [Rune chrome](../../../../llm/domains/rune-chrome.md)
- [Rune editor](../../../../llm/domains/rune-editor.md)
