# Resume agent conversations in place

## Goal

Extend the existing Claude Stop → Resume flow to Codex, Devin, OpenCode, and
Antigravity. Resume the conversation active in the stopped pane without changing
its account, checkout, workspace, tab, or split layout.

## Scope

Goko's local agent presets, including named accounts where supported. Keep the
Claude behavior. Shell, custom commands, cloud sessions, and recovery after
restarting Goko are outside this change.

- Never infer identity from the newest conversation, a shared database,
  timestamps, or a matching directory alone.
- Do not change the daemon protocol, database schema, or user/provider
  configuration files.
- Stop still stops the process when identity capture is unavailable, fails, or
  times out.

## Behavior

When the user presses Stop in the toolbar or sidebar, capture identity from
that pane before sending the stop request. Do this off the UI thread with a
short deadline. Store the result against the stopped Goko session, not against
the active tab or project.

| Preset | Exact identity at Stop | Resume command |
|---|---|---|
| Claude | Existing recorded Claude ID | `claude --resume <id>` |
| Codex | Unique rollout or writer lock owned by the pane's Codex process. Prefer a local per-pane backend where the installed CLI supports `--no-daemon`, so the shared server cannot hide ownership. | `codex resume <id>` |
| Devin | Unique PID-owned `session_locks/<id>.lock` in the original account, with a matching session in that account's database | `devin --resume <id>` |
| OpenCode | The active route from OpenCode's TUI API, reported to a unique Goko-owned channel for that launch | `opencode --session <id>` |
| Antigravity | Unique PID-owned `presence/<id>.lock` and matching saved conversation under the original `AGY_DIR` | `agy --conversation <id>` |

An ended preset pane shows Resume. Recheck the exact ID in the original local
profile and confirm the checkout before spawning. Keep the original
environment and executable; use the existing same-pane replacement only once
the new PTY has started. Retain the stopped pane and show a reason if
verification or launch fails.

## Edge cases

- No saved conversation, multiple matches, stale OpenCode data, unsupported
  provider/platform, or a missing checkout or profile: Stop still works; a
  later Resume reports what could not be verified.
- A newer live identity supersedes the ID originally used to resume a
  non-Claude pane. Never fall back to that old ID if capture is ambiguous.
- OpenCode loads a Goko-owned local TUI plugin only on compatible new
  launches; leave an explicit user `OPENCODE_TUI_CONFIG` untouched. Old panes
  without a verified ID cannot resume through this flow.
- A stale worker reply, duplicate click, or pane closed while a request was
  pending must not stop or replace another pane.

## Interfaces

Reuse the process inspection in `app-core::session_debug` for direct,
process-owned evidence; keep shared-server heuristics out of resume. Use the
history/profile readers in `app-core::handoff` to validate exact IDs without
building a handoff or modifying provider stores. A local OpenCode launch helper
supplies plugin configuration and a per-launch capture channel under Goko's
state directory. Rune owns capture deadlines, stopped-session identity, and
same-pane placement.

## Verification

Run provider fixtures for exact IDs, changed IDs, profile/checkout mismatches,
missing history, and ambiguous processes. Exercise Stop/Resume, duplicate
clicks, stale replies, and failed PTY startup in Rune. Verify the flow in
the bundled macOS app using isolated profiles; verify the Codex CLI and the
OpenCode TUI route with the installed versions, without submitting anything
to a real account. Run workspace build, fmt, Clippy, tests, and wiki validation.

## Related context

- [Rune chrome](../../../../llm/domains/rune-chrome.md)

## Previous work

- [Claude Resume delta](../claude-resume/delta.md)
