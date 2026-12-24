# Claude worker rows in the sidebar

## Goal

A session whose Claude Code is running worker agents (the in-process agents
Claude Code starts with its Agent tool) shows one child line per running
worker under its sidebar row, so the user sees the fan-out without opening the
terminal.

Today the sidebar only reports agent CLIs that are separate OS processes
(`crates/app-core/src/subagents.rs`). Claude Code workers run inside the one
`claude` process, so the process table never shows them and the row reads
`↳ claude` no matter how many workers run.

## Scope

In scope:

- Reading Claude Code's own files to list the running workers of each `claude`
  process found under a running Goko session.
- Showing those workers as display-only child lines under the session row.

Out of scope:

- Clicking a worker line, opening its transcript, or stopping a worker.
- Worker lines in the ⌥↑/↓ row walk, selection, hover actions, or the
  accessibility row list.
- Workers of Codex, Devin, OpenCode, or Antigravity.
- Changing the existing `↳ claude` label or the activity dot rule.
- Showing a worker's current step (`Initializing…`, tool name).

## Behavior

### Where the data comes from

All paths are below one Claude profile directory. The profile for a session is
what `app_core::handoff::source_profile("claude", &session.argv, &folders)`
returns: the `CLAUDE_CONFIG_DIR` of a Goko-launched account, otherwise the
default Claude folder.

For each `claude` process already listed for a session in the `SubagentMap`:

1. Read `<profile>/sessions/<pid>.json` and take its `sessionId`. The value is
   used only if it parses as a UUID.
2. Find `<profile>/projects/<any>/<sessionId>/subagents/`, walking the
   `projects` entries the same way `crates/app-core/src/handoff.rs` (`claude`)
   does, including its entry limit and its refusal to follow a symlinked
   project entry.
3. Each `agent-<id>.jsonl` there is one worker; `agent-<id>.meta.json` beside
   it holds the worker's `description`.

### When a worker counts as running

A worker is running when both hold:

- its `agent-<id>.jsonl` was modified within the last 10 minutes, and
- the last `assistant` record in the final 64 KiB of the file is not terminal.

A terminal assistant record is one whose `message.stop_reason` is `end_turn`,
or whose `message.content` holds a `tool_use` named `SubagentHandback`.

This refines the approved "last line is not `end_turn`" rule after checking
real transcripts: of 51 finished workers, 48 ended with a `SubagentHandback`
tool call followed by `attachment` and `user` records, and only 2 ended with
`end_turn`. Reading the literal last line would have kept every one of those
48 on screen for 10 minutes.

When the final 64 KiB holds no assistant record at all, the worker counts as
running; the 10-minute limit still removes it.

A worker that is continued after handing back gets new records, so its last
assistant record is no longer terminal and it shows again.

### What the sidebar shows

- Under the session row, one line per running worker, in order of file
  creation time (ties broken by file name), oldest first.
- Each line shows the worker's `description`, in the muted sub-label style,
  indented under the session's label, truncated in the middle when it does not
  fit, with the full text as help when truncated.
- At most 6 worker lines. With more than 6 running workers, the first 5 are
  shown and the sixth line reads `+N more`, where N is the number not shown.
- The lines are display-only: no press action, no hover actions, no selection
  fill, no entry in `sidebar::rows`.
- The session row's own line keeps its height, label, `↳ claude` text and
  trailing actions.
- The list refreshes on the existing two-second sub-agent scan.

### Limits on what is read

- At most 64 `agent-*.jsonl` files are examined per `claude` process, newest
  modified first.
- At most the final 64 KiB of a transcript and the first 16 KiB of a
  `meta.json` or `sessions/<pid>.json` are read.
- `description` is cut to 200 characters (the existing `COMMAND_LIMIT`).

## Edge cases

- `sessions/<pid>.json` missing, unreadable, not JSON, or without a UUID
  `sessionId`: that process has no workers; nothing is reported.
- No `subagents` directory for the session: no workers.
- `meta.json` missing, unreadable, or without a non-empty `description`: the
  line reads `worker`.
- A worker killed mid-run, or whose parent `claude` was interrupted, keeps its
  line until its transcript is 10 minutes old.
- The parent `claude` process exits: it leaves the `SubagentMap`, so its
  workers disappear on the next scan regardless of transcript age.
- Two `claude` processes under one session: their workers are listed together
  under that session, ordered as above.
- A `claude` started by hand in a shell with a `CLAUDE_CONFIG_DIR` other than
  the default: its workers are not found. This is the same kind of limit the
  module already documents for named Codex homes.
- A malformed line inside the transcript tail is skipped; the scan continues
  with the lines before it.
- Windows: `not specified in design` whether Claude Code writes
  `sessions/<pid>.json` there. When the file is absent the feature shows
  nothing, as in the first edge case.

## Interfaces

- `crates/app-core/src/subagents.rs`
  - `pub struct Worker { pub description: String }`
  - `pub type WorkerMap = HashMap<String, Vec<Worker>>` — Goko session id to
    its running workers. A session with none has no entry.
  - `pub fn claude_workers(profile: &Path, pid: u32, now: SystemTime) -> Vec<Worker>`
    — the running workers of one `claude` process.
  - `pub fn compute_workers(sessions: &[SessionInfo], agents: &SubagentMap, folders: &Folders, now: SystemTime) -> WorkerMap`
- `apps/rune/src/editor/backend.rs`: `ReplyData::Subagents` gains
  `workers: app_core::subagents::WorkerMap`, filled in the `Req::Subagents`
  arm from the map `debug_sample` returns. `debug_sample` itself is unchanged,
  so the handoff sample that also calls it reads no worker files.
- `apps/rune/src/main.rs`: `State` gains `workers: WorkerMap`, set from the
  reply beside `subagents`.
- `apps/rune/src/sessions.rs`: `pub fn session_workers(&self, key: &str) -> &[Worker]`.
- `apps/rune/src/sidebar.rs`: `session_row` appends the worker lines to the
  column it already returns.

No protocol, daemon, storage schema, or dependency change.

## Verification

- Unit tests in `crates/app-core/src/subagents.rs` over a temporary profile
  directory: a running worker, a worker ended by `end_turn`, a worker ended by
  `SubagentHandback` followed by attachment records, a transcript older than 10
  minutes, a missing `meta.json`, a `sessionId` that is not a UUID, and a
  symlinked project entry.
- A layout test in `apps/rune/src/sidebar.rs`: worker lines mount under the
  session row, the session row keeps `ROW_H`, 8 workers render 5 lines plus
  `+3 more`, and `sidebar::rows` is unchanged by workers.
- `cargo test -p app-core subagents`, `cargo test -p rune sidebar`,
  `cargo clippy --all-targets`.
- In the Goko window: start a Claude Code session, have it run several
  workers, and check the lines appear, match the terminal's worker list, and
  disappear within one scan of each worker finishing.

## Related context

- [Rune chrome](../../../llm/domains/rune-chrome.md)
