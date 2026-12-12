# Chat file preview tabs tasks

## Design

[Chat file preview tabs](design.md)

## Global Constraints

- Preview files only inside registered project roots or listed worktrees, with worker-side checkout and symlink validation; never read files on the UI thread.
- Preview tabs are read-only, capped at eight tabs and 1 MiB of file text each, and do not modify Editor drafts, terminal sessions, `rune.tabs`, or database schemas.
- File-manager, clipboard, and Editor navigation actions require a separate deliberate menu selection. Leave Bot team coordinator and non-URI terminal links unchanged.

## Impact map

Entry: `apps/rune/src/bots/chat.rs::plain_text` and `apps/rune/src/bots/team_chat.rs::member_post`/`owner_post` render chat links through `apps/rune/src/bots/links.rs::open`; `apps/rune/src/term.rs::find_links` recognizes terminal links and `apps/rune/src/panes.rs::State::open_terminal_link` dispatches them.

Flow: chat URI -> registered project/worktree match in `links::open_file` -> preview tab -> bounded backend file read -> read-only preview view; terminal text -> `term::find_links`/`row_links` -> `State::open_terminal_link` -> existing URI validation and same preview. Explicit menu Open in Editor uses the guarded route; terminal path-with-line links still open the Editor.

State changes: valid chat or terminal file URIs set `State.view` to Preview and keep ephemeral tab state, bounded content and per-tab wrap without changing `EditorState.doc/tabs` or terminal `panes::Tab`; existing path-with-line terminal links still navigate to the Editor.

External effects: existing backend filesystem reads and optional explicit file-manager reveal, clipboard copy, or guarded Editor navigation; no daemon request, DB migration, or implicit OS file launch.

Change candidates: `apps/rune/src/file_preview.rs`, `apps/rune/src/bots/links.rs`, `apps/rune/src/term.rs`, `apps/rune/src/panes.rs`, `apps/rune/src/main.rs`, `apps/rune/src/chrome.rs`, `apps/rune/src/editor/backend.rs`, `apps/rune/src/editor/files.rs`, `apps/rune/src/editor/navigation.rs`, `apps/rune/src/view_tests.rs`, `docs/llm/domains/goko-bots.md`, `docs/llm/domains/rune-chrome.md`.

Verification: focused `goko-rune` terminal URI/preview/link/view tests and existing `app-core` file-read tests; `cargo build --workspace`, `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `git diff --check`; native scratch-home click-through.

Verified at: ed909ec620f2f285d6109db01dce0c81ca6ce478

## Tasks

### Task 1 - Validated bounded preview read

Files: `apps/rune/src/editor/backend.rs::Req`, `apps/rune/src/main.rs::State::apply_reply`, `apps/rune/src/file_preview.rs::PreviewState`.

Interfaces: a preview read carries a registered project ID, checkout, relative path, and request token; a bounded file reply lands only on the matching live preview tab. Consume `app_core::projects::file_checkout` and `app_core::git_view::file` without installing an Editor document.

Change: validate the checkout and path again on the worker, reject symlinks outside it and `.git` paths, distinguish missing/unreadable/binary/non-UTF-8/truncated text, and discard replies for closed or superseded tabs.

Verify: `cargo test -p goko-rune preview_read` and `cargo test -p app-core file` cover valid text, rejected escape, 1 MiB truncation, and a late reply after close.

Progress: done
Result: `cargo test -p goko-rune preview_read --offline` (2 passed) and `cargo test -p app-core file --offline` (34 passed) - worker revalidates registered checkout, rejects traversal and symlink escape, bounds reads; closed-tab reply ignored.

### Task 2 - Independent preview tabs in the shared strip

Files: `apps/rune/src/file_preview.rs::PreviewState`, `apps/rune/src/main.rs::State`, `apps/rune/src/chrome.rs::tab_bar`.

Interfaces: an ephemeral `View::Preview` and preview tab state beside, but not inside, terminal `panes::Tab`. Opening a path creates or focuses its preview; selecting a terminal tab restores `View::Terminal`; a closing preview never stops a session.

Change: show the selected read-only preview beside the active terminal tab; keep at most eight distinct previews, handle duplicates, closing the active or last preview, switching views/workspaces, and restart without persisting previews.

Verify: `cargo test -p goko-rune preview_tabs` covers tab order/selection, duplicate clicks, the eight-tab limit, close fallback, and unchanged terminal session state.

Progress: done
Result: `cargo test -p goko-rune preview_tabs --offline` (3 passed) - preview pills sit beside the active terminal, switch back without closing its session, close to the terminal, reuse existing files, cap at eight, and scroll in a narrow window.

### Task 3 - Read-only viewer and explicit file actions

Files: `apps/rune/src/file_preview.rs::view`/`menu_layer`, `apps/rune/src/editor/files.rs::reveal`, `apps/rune/src/editor/navigation.rs::navigate`, `apps/rune/src/main.rs::view`, `apps/rune/src/view_tests.rs::preview_view`.

Interfaces: the preview renders bounded numbered selectable text with per-tab Word Wrap; its menu offers Open in Editor via guarded navigation, Reveal in Finder/file manager, Copy Path, and Copy Relative Path.

Change: expose path and read/error state, keep wrap in the preview tab only, copy the correct absolute/relative paths, and ensure cancelling a dirty Editor guard does not navigate or discard the draft.

Verify: `cargo test -p goko-rune preview_view` and `cargo test -p goko-rune preview_menu` cover text/error display, wrap, clipboard requests, and Cancel in a dirty Editor.

Progress: done
Result: `cargo test -p goko-rune preview_ --offline` (10 passed) - numbered virtualized selectable lines, capped-file notice, file-menu actions, path copying, per-tab wrap, and dirty-Editor Cancel keep the preview and draft intact.

### Task 4 - Route chat links, document and check in the native app

Files: `apps/rune/src/bots/links.rs::open_file`, `apps/rune/src/view_tests.rs::a_file_uri_in_the_owners_bot_chat_opens_the_registered_project`, `docs/llm/domains/goko-bots.md::BOT-chat-file-links`, `docs/llm/domains/rune-chrome.md::RNC-file-preview-tabs`.

Interfaces: keep URI detection in `rune-kit` and the registered-checkout match in `links`; route valid local file links to preview instead of setting Editor view. Keep remote links, worker reports, and web URLs unchanged; merge `delta.md` into the two wiki requirements after verification.

Change: verify a bare link, explicit Markdown link, wrapped path, registered worktree and unregistered or remote path, then check native Goko Dev opens a file tab beside a live terminal and its menu works using a scratch home.

Verify: `cargo test -p rune-kit --features markdown`, `cargo test -p goko-rune`, `cargo build --workspace`, `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `git diff --check`, and isolated native click-through.

Progress: in progress
Result: Chat file links open a separate read-only preview. An isolated native bundle opened `tasks.md` beside a live shell tab; Copy Path, Copy Relative Path, Word Wrap, and Open in Editor worked. Reveal in Finder was listed but not launched. `cargo test -p rune-kit --features markdown` passed 125 tests and doctests; DeepSeek V4.1 Flash Max reviewed the chat preview and its worker-refusal finding was fixed. The current `cargo test -p goko-rune --offline` passed 1192/1192, including dirty-Editor and refusal cases; the wiki validator reported 0 errors and one existing near-duplicate-ID warning. Build, format, and clippy pass. Full workspace tests still fail on five unrelated `bot_skill_projects_ipc` cases because `bot.skill_projects.*` requests are not accepted by the protocol, so final verification remains open.

### Task 5 - Open local terminal-output URIs in previews

Files: `apps/rune/src/term.rs::find_links`/`row_links`, `apps/rune/src/panes.rs::State::open_terminal_link`, `apps/rune/src/bots/links.rs::open`, `apps/rune/src/view_tests.rs`.

Interfaces: detect `file:///` tokens in terminal rows, including terminal-wrapped rows, and pass their complete URL to the existing registered-checkout preview handler; web URLs and path-with-line Editor links retain their existing routes.

Change: clicking a local terminal file URI opens or focuses a read-only preview beside the terminal, without OS file launch or Editor draft mutation. Malformed or unregistered paths leave the terminal active with a notice.

Verify: focused `goko-rune` terminal link and preview tests cover wrapped URLs, local and invalid/unregistered URIs, existing HTTP and path-with-line links; then run the workspace and native checks from Task 4.

Progress: in progress
Result: A file URI printed in a scratch-home Goko Test terminal opened `tasks.md` in a read-only preview beside the running `zsh` tab; switching back preserved the session. Focused terminal, wrapped-URI, invalid-path, preview, and worker-refusal tests passed, as did all 1192 Rune tests. Web URLs and path-with-line links retain their routes. Full workspace verification remains blocked by the five unrelated `bot_skill_projects_ipc` failures noted above.

## Files inspected, no change

- `crates/app-core/src/git_view.rs::file` - existing bounded 1 MiB checkout-relative file reader with symlink containment.
- `crates/app-core/src/projects.rs::file_checkout` - existing registered project/worktree validation.
- `crates/rune-kit/src/markdown/autolink.rs::file_uris` - existing local file URI recognition, including wrapped links.
- `apps/rune/src/panes.rs::State::activate_tab_id` - existing terminal pill selection and terminal session state to preserve.

## Approval Gate

Status: approved

## Decision Log

Decision D1 (2026-11-29, approved by user): Extend the preview to bare local `file:///` links in terminal output; leave web and path-with-line links unchanged. The same registered-checkout validation and read-only preview apply.
