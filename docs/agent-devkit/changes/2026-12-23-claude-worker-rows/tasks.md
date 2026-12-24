# Claude worker rows tasks

## Design

[Claude worker rows in the sidebar](design.md)

## Global Constraints

- A worker is running when its `agent-<id>.jsonl` was modified within the last
  10 minutes and the last `assistant` record in the final 64 KiB is not
  terminal; terminal means `message.stop_reason` is `end_turn` or
  `message.content` holds a `tool_use` named `SubagentHandback`.
- Read limits: at most 64 `agent-*.jsonl` files per `claude` process (newest
  modified first), the final 64 KiB of a transcript, the first 16 KiB of a
  `meta.json` or `sessions/<pid>.json`, and 200 characters of `description`.
- A `sessionId` is used in a path only after it parses as a UUID; a symlinked
  `projects` entry is never followed.
- Worker lines are display-only: no press action, no hover actions, no entry
  in `sidebar::rows`.
- No protocol, daemon, storage schema, or dependency change.

## Impact map

```text
Entry: apps/rune/src/sessions.rs::poll_subagents (queues Req::Subagents every 2 s)
Flow: sessions.rs::poll_subagents → editor/backend.rs Req::Subagents arm → backend.rs::debug_sample → app_core::subagents::compute_subagents + add_codex_daemon_agents → ReplyData::Subagents → main.rs reply handler (State.subagents, State.debug) → sessions.rs::session_subagents → sidebar.rs::session_row
State changes: none found (in-memory State fields only)
External effects: reads the process table with ps; planned (pending approval): reads files under the Claude profile directory, writes nothing
Change candidates: crates/app-core/src/subagents.rs, crates/app-core/src/handoff.rs, apps/rune/src/editor/backend.rs, apps/rune/src/main.rs, apps/rune/src/sessions.rs, apps/rune/src/sidebar.rs, docs/llm/domains/rune-chrome.md
Verification: cargo test -p app-core subagents; cargo test -p goko-rune sidebar; cargo test -p goko-rune sessions; cargo fmt --check; cargo clippy --workspace --all-targets -- -D warnings
Verified at: 6aa6f449364cf1f229c9189c44ea2a1ffb8ffd91
```

## Tasks

### Task 1 — List the running workers of one `claude` process

Files: `crates/app-core/src/subagents.rs::Worker`, `crates/app-core/src/subagents.rs::claude_workers`, `crates/app-core/src/handoff.rs::DIR_LIMIT`

Interfaces: produces `pub struct Worker { pub description: String }` (derives `Clone, Debug, PartialEq, Eq`) and `pub fn claude_workers(profile: &Path, pid: u32, now: SystemTime) -> Vec<Worker>` for Task 2. Consumes `handoff::DIR_LIMIT`, whose visibility becomes `pub(crate)`; its value does not change.

Change:

- Read the first 16 KiB of `<profile>/sessions/<pid>.json`; take `sessionId` and keep it only when `uuid::Uuid::parse_str` accepts it. Any failure returns an empty list.
- Walk at most `DIR_LIMIT` entries of `<profile>/projects`; skip an entry whose own file type is a symlink; the first entry containing a real directory `<sessionId>/subagents` is the worker directory. None found returns an empty list.
- Collect that directory's `agent-*.jsonl` regular files (symlinks skipped), keep the 64 with the newest modification time, and drop those modified more than 10 minutes before `now`.
- For each remaining file, read its final 64 KiB, drop the first partial line when the read did not start at offset 0, and find the last line that parses as JSON with `type == "assistant"`. Unparseable lines are skipped. The worker is finished when that record's `message.stop_reason` is `"end_turn"` or any `message.content[]` item has `type == "tool_use"` and `name == "SubagentHandback"`. No assistant record in the tail means still running.
- For each running worker, read the first 16 KiB of the sibling `agent-<id>.meta.json`; `description` is its `description` string trimmed and cut to `COMMAND_LIMIT` characters, or `worker` when the file is missing, unreadable, or the value is absent or empty.
- Return the running workers ordered by file creation time, oldest first; when creation time is unavailable or equal, by file name.

Verify: new unit tests in `crates/app-core/src/subagents.rs`, each over a `crate::test_support::TempDir` profile with `sessions/77.json` naming a UUID and a `projects/-work-app/<uuid>/subagents/` directory; all fail before the change (the function does not exist) and pass after with `cargo test -p app-core subagents`:

- `a_worker_still_calling_tools_is_running`: last assistant record is a `tool_use` named `Bash`, followed by a `user` tool result and two `attachment` records, meta description `Fix daemon findings` → one worker `Fix daemon findings`.
- `a_worker_that_ended_its_turn_is_not_running`: last assistant record has `stop_reason: "end_turn"` → empty.
- `a_worker_that_handed_back_is_not_running`: last assistant record is a `tool_use` named `SubagentHandback`, followed by a `user` record and three `attachment` records → empty.
- `a_stale_transcript_is_not_running`: a running-shaped transcript with its modification time set 11 minutes before `now` → empty; set 9 minutes before → one worker.
- `a_worker_without_meta_is_named_worker`: no `meta.json` → description `worker`; a `meta.json` with `"description": ""` → `worker`.
- `a_session_id_that_is_not_a_uuid_is_ignored`: `sessions/77.json` with `"sessionId": "../../etc"` → empty; a missing `sessions/77.json` → empty; a file that is not JSON → empty.
- `a_symlinked_project_entry_is_not_followed` (`#[cfg(unix)]`): the project directory is reached only through a symlink in `projects` → empty.
- `a_malformed_tail_line_is_skipped`: a broken JSON line after a `tool_use` assistant record → one worker.
- `workers_are_ordered_oldest_first`: two running workers created in a known order → that order.
- `a_long_description_is_cut`: a 300-character description → 200 characters.

Progress: todo
Result: none

### Task 2 — Map workers to Goko sessions

Files: `crates/app-core/src/subagents.rs::WorkerMap`, `crates/app-core/src/subagents.rs::compute_workers`

Interfaces: consumes `claude_workers` and `Worker` from Task 1, `SubagentMap`, `crate::handoff::source_profile`, and `crate::handoff::Folders`. Produces `pub type WorkerMap = HashMap<String, Vec<Worker>>` and `pub fn compute_workers(sessions: &[SessionInfo], agents: &SubagentMap, folders: &Folders, now: SystemTime) -> WorkerMap` for Task 3.

Change: for each session with an entry in `agents`, resolve the profile once with `source_profile("claude", &session.argv, folders)`; with no profile the session is skipped. For each of its sub-agents whose `agent` is `claude`, in the map's pid order, append `claude_workers(profile, pid, now)`. A session whose combined list is empty gets no entry. Sessions absent from `agents` are never scanned, so a `claude` process that has exited contributes nothing.

Verify: new unit tests, run with `cargo test -p app-core subagents`:

- `workers_are_keyed_by_the_goko_session`: one running session whose `SubagentMap` entry holds `claude` pid 77 and `devin` pid 78, default Claude folder pointing at a temp profile with one running worker for pid 77 → the map has that session id with one worker, and pid 78 causes no file read failure.
- `a_launch_profile_overrides_the_default_folder`: session argv `env CLAUDE_CONFIG_DIR=<temp profile> claude`, default folder pointing at an empty directory → the worker under the launch profile is found.
- `two_claude_processes_share_one_session_entry`: pids 77 and 79 each with one running worker → one entry with both, pid 77's first.
- `a_session_without_agents_has_no_entry`: a running session missing from `agents`, with worker files present on disk → empty map.

Progress: todo
Result: none

### Task 3 — Carry the worker map to the UI state

Files: `apps/rune/src/editor/backend.rs::ReplyData`, `apps/rune/src/editor/backend.rs::run` (the `Req::Subagents` arm), `apps/rune/src/main.rs::State`, `apps/rune/src/main.rs` (the `backend::Req::Subagents` reply handler), `apps/rune/src/sessions.rs::session_workers`

Interfaces: consumes `compute_workers` and `WorkerMap` from Task 2. Produces `ReplyData::Subagents { agents, workers, debug }`, `State.workers: WorkerMap`, and `pub fn session_workers(&self, key: &str) -> &[app_core::subagents::Worker]` for Task 4.

Change:

- The `Req::Subagents` arm calls `compute_workers(sessions, &agents, &Folders::from_env(), SystemTime::now())` after `debug_sample` and returns it in the reply. `debug_sample` and its second caller, the handoff sample, are unchanged.
- `State::new` starts `workers` empty; the reply handler replaces it in the same branch that replaces `subagents`, so both change in one frame.
- `session_workers` returns the session's slice, or an empty slice when it has no entry.
- Every other construction or match of `ReplyData::Subagents` (the test in `apps/rune/src/sessions.rs` around `the_subagent_read_waits_for_the_previous_answer`, if it builds the reply) gains the field.

Verify: `cargo build -p goko-rune` compiles; `cargo test -p goko-rune sessions` passes, including a new case `a_session_without_workers_has_none` asserting `session_workers` is empty for an unknown key and returns the inserted workers for a known one.

Progress: todo
Result: none

### Task 4 — Draw the worker lines under the session row

Files: `apps/rune/src/sidebar.rs::session_row`, `apps/rune/src/sidebar.rs::WORKER_LINES` (new constant, value 6)

Interfaces: consumes `State::session_workers` from Task 3. Produces no interface.

Change:

- `session_row` already returns `col().child(b)`. After `b`, append one fixed-height line per shown worker to that column; the session row element `b` itself is not modified, so its `ROW_H` height, key, press handler, label cell and action cell stay as they are.
- A worker line is a row of `ROW_H - 8.0` height holding one text in the `SUBS` style and `ink.muted` colour, left-padded so its text starts under the session label (the row's existing padding plus the icon cell and its gap), with `min_w(0.0)`, `truncate_middle()` and `help_when_truncated(description)`. It has no key that `sidebar::rows` reports, no press or hover handler, and no fill layer.
- With at most `WORKER_LINES` workers, every worker gets a line. With more, the first `WORKER_LINES - 1` get a line and the last line reads `+N more`, N being the number not shown.
- `sidebar::rows`, `step`, and `activate` are not touched.

Verify: new tests in `apps/rune/src/sidebar.rs`, built like `a_session_row_lays_label_by_the_icon_and_actions_trailing` (mount `sidebar` in a `Runtime` at 260×700), run with `cargo test -p goko-rune sidebar`:

- `worker_lines_mount_under_their_session_row`: a session with workers `Fix daemon findings` and `Fix bots chat findings` → both texts are mounted, each rect starts at or below the session row's bottom edge, the first is above the second, both start at the same x as the session label cell, and the session row's height is `ROW_H` within 0.5.
- `more_than_six_workers_collapse_into_a_count`: 8 workers named `w1`…`w8` → `w1`…`w5` and `+3 more` are mounted, `w6` is not.
- `worker_lines_are_not_sidebar_rows`: `rows(&s)` returns the same keys with 3 workers inserted as with none.
- The existing sidebar tests still pass unchanged, including the worktree row-height assertion near `sidebar-worktree:p1:1`.

Manual check, not automatable: build and run this checkout's app (not the installed one), start a Claude Code session, have it run at least three workers, and inspect the Goko window only: the lines match the terminal's worker list, each disappears within one two-second scan of its worker finishing, and ⌥↑/↓ skips them.

Progress: todo
Result: none

### Task 5 — Record the behavior in the wiki

Files: `docs/llm/domains/rune-chrome.md` (`## Requirements`, `## Flow`, `## Tests`)

Interfaces: consumes [delta.md](delta.md). Produces no interface.

Change: through `document-wiki`'s `## Task updates`, add the `RNC-sidebar-workers` block from the delta to `## Requirements` in ID order, with its `Evidence:` paths checked against the files Tasks 1–4 changed. Add to `## Flow`, beside the paragraph on the two-second sub-agent scan, that the same scan lists each `claude` process's running workers from `<profile>/sessions/<pid>.json` and `<profile>/projects/<project>/<sessionId>/subagents/`, with the 10-minute and terminal-record rule and the read limits. List the new tests under `## Tests`. `docs/llm/INDEX.md` lists only prefixes and retired IDs, so it does not change.

Verify: `grep -n 'RNC-sidebar-workers' docs/llm/domains/rune-chrome.md` finds the requirement heading; `RNC-sidebar-workers` is absent from `## Retired requirement IDs` in `docs/llm/INDEX.md`; the wiki block equals the delta's `Requirement:` block after trimming blank lines; `grep -rn 'agent-devkit/changes' docs/llm` finds no link into a change folder.

Progress: todo
Result: none

## Files inspected, no change

- `crates/app-core/src/session_debug.rs` — the existing PID-to-conversation lookup uses `lsof` on inspected panes only; too costly for a two-second scan of every session, so it is not reused.
- `crates/app-core/src/activity.rs` — `claude_session_id` reads `--session-id` from launch argv; a `claude` typed into a shell has none, so the pid file is used instead.
- `crates/app-core/src/accounts.rs` — source of the default Claude folder behind `Folders::from_env`.
- `apps/rune/src/chrome.rs`, `apps/rune/src/panes.rs` — reset `subagents_at` to force a rescan; workers ride the same request, so no change.
- `AGENTS.md` — repository checks.

## Approval Gate

Status: pending

## Decision Log

None.
