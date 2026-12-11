# Multi-provider Resume tasks

## Design

[Resume agent conversations in place](design.md)

## Global Constraints

- Never infer identity from the newest conversation, a shared database,
  timestamps, or a matching directory alone.
- Do not change the daemon protocol, database schema, or user/provider
  configuration files.
- Stop still stops the process when identity capture is unavailable, fails, or
  times out.

## Impact map

- Entry: `chrome::controls_bar`, `sidebar::session_actions`.
- Flow: the Stop action calls `State::stop_session`; first capture would use
  the editor worker and app-core diagnostics. The existing Resume button calls
  the worker's `Req::ClaudeResume`, then Rune uses `Placement::Resume` to replace
  the session in its existing pane.
- State changes: the current flow records the replacement PTY's metadata
  and layout; new capture results belong to the matching stopped PTY in
  memory.
- External effects: process and local history reads, OpenCode plugin setup
  under Goko's home, daemon Stop/Create/Delete.
- Change candidates: `app-core` agent launches, session diagnostics and
  history validation; Rune's session controls, backend and session lifecycle;
  Rune chrome wiki.
- Verification: `cargo test -p app-core`, `cargo test -p goko-rune`, workspace
  checks, bundled macOS app, and the wiki validator.
- Verified at: `b26438fd7ad58c361e944bced7b7652fd7579cfb`;
  the Claude and multi-provider Resume changes were verified together over
  this baseline.

## Tasks

### Task 1 — Capture and validate provider identity

Files: `crates/app-core/src/agents.rs::argv_for_account`,
`crates/app-core/src/session_debug.rs::capture_for_stop`,
`crates/app-core/src/handoff.rs::source_profile`, their tests, and the Goko
OpenCode TUI helper.

Interfaces: Given a live session and its original argv, discover one exact
conversation identity or return an unavailable reason. Given the stopped
session and that identity, return validated resume argv or an error.

Change: Use process-owned files for Codex, Devin, and Antigravity, and the
per-launch OpenCode TUI route. Preserve and validate profile and checkout;
keep Claude's recorded-ID path. Ignore stale observations and reject ambiguous
identity or history that is missing or in the wrong profile/checkout.

Verify: `cargo test -p app-core --locked`; provider fixtures distinguish two
concurrent panes in one checkout and reject cross-profile IDs. Probe the
installed Codex and OpenCode binaries with isolated histories.

Progress: done
Result: app-core tests passed, including stale launch ID, account and checkout
mismatch, and missing or ambiguous history. Installed Codex 0.172.0 resumed an
isolated synthetic ID with its own writer lock. Installed OpenCode 1.19.6
returned the matching nonce, PID and session ID from its TUI. Both CLI probes
ran without outbound networking or real account data.

### Task 2 — Wire Stop and Resume into Rune

Files: `apps/rune/src/sessions.rs::State::stop_session`,
`apps/rune/src/editor/backend.rs::Req`, `apps/rune/src/main.rs::State::apply_reply`,
`apps/rune/src/chrome.rs::controls_bar`, `apps/rune/src/sidebar.rs::session_actions`,
and the Rune tests.

Interfaces: Use Task 1's capture and validation in the existing backend
worker. Pass valid resume argv to the existing same-pane placement.

Change: Capture before Stop in the toolbar and sidebar with a deadline;
leave force-kill and Close pane working. Offer Resume on ended preset panes.
Keep stopped panes on validation or launch failure and guard against
duplicate requests, late replies, and disappearing panes.

Verify: `cargo test -p goko-rune --locked`; native fixture verifies that
Stop → Resume replaces only the targeted PTY for every preset and that an
ambiguous or missing ID neither prevents Stop nor launches another chat.

Progress: done
Result: Rune tests passed, including duplicate Stop, late captures and failed
PTY startup. The macOS app resumed the exact ID and checkout in the same pane
for all five synthetic presets. Two concurrent Codex panes in the same
checkout kept separate IDs. A missing Antigravity conversation stopped
normally, refused Resume, and kept the pane. Workspace build, formatting,
Clippy and tests passed; the wiki validator reported no errors or warnings.

## Files inspected, no change

- `crates/app-core/src/store.rs::SessionMeta` — existing argv, checkout, and
  project metadata are sufficient; no schema change.
- `apps/rune/src/panes.rs::State::place_session` — reuse same-pane replacement
  instead of modifying split layout or persistence.
- `apps/rune/bundle-macos.sh` — package both app and daemon using the
  existing bundle flow.

## Approval Gate

Status: approved

## Decision Log

None.
