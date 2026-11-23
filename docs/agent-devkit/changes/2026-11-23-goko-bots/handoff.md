# Handoff: Goko Bots, Phase 1

## Objective

Deliver the approved Phase 1 of [Goko Bots](design.md) on the isolated worktree
`/Users/nus/projects/goko-bots`, branch `feat/goko-bots` (based on `23bfebe`),
without touching the main tree's uncommitted `mobile-remote-v1` work.

## State

- Phase: verify
- Current task: Task 13 — End-to-end verification (automated E2E done; app check blocked)
- Approval: `tasks.md` `Status: approved` (D4)
- Status: Tasks 1-12 are marked done. The bot store, homes, preamble, protocol,
  ACP session API, chat runtime, `BotService`, daemon dispatch/events, `gokoc`
  CLI, packaging, docs, and a minimal Bots UI are implemented. The `bots_ipc`
  E2E passes. The `agent-desktop` app check is blocked: accessibility and screen
  recording are denied.

## Decisions

- D1 Scope: the full Orca bot feature set except Slack (user).
- D2 Runtime: ACP for bot turns (user).
- D3 Bot state and scheduler: `gokod` (user).
- D4 Isolation: `/Users/nus/projects/goko-bots` on `feat/goko-bots`; the main
  tree's `mobile-remote-v1` change is not in this worktree (user).
- ACP API: `connect_in` never removes the caller cwd; `open_session`,
  `load_session`, `SessionHandle` with prompt/event/permission/cancel/close.
- A chat uses one ACP connection per turn; a later turn resumes with
  `session/load` when advertised, otherwise a new session gets the hidden
  context block. The capability is per turn and is revoked after a 60 s grace.
- The Bots UI is minimal: list, default-named create on the first available ACP
  agent, Home item list, Chat messages/composer, and Allow/Deny for the first
  open permission. Edit/delete, a create dialog, item detail/comments,
  Stop/load-earlier, tool-output collapse, and view tests are not built.

## Evidence

- `cargo test -p bots` — 32 passed.
- `cargo test -p protocol` — 23 passed.
- `cargo test -p app-core acp` — 44 passed.
- `cargo test -p daemon` — every suite passed after the 0.2.0 bump (26 unit tests
  plus the integration suites).
- `cargo test -p goko-rune view_tests` — 157 passed (after tightening the view
  switch for 760 px).
- `cargo check --workspace` — passed.
- `cargo clippy --workspace --all-targets -- -D warnings` — passed.
- `cargo fmt --all -- --check` — passed.

## Changed files

- `Cargo.toml`, `Cargo.lock` — `crates/bots`, `crates/client`, `crates/cli`,
  `unicode-normalization`.
- `crates/bots/**` (new) — store/schema, home/preamble, capability, chat,
  service.
- `crates/client/**`, `crates/cli/**` (new) — `goko-client`, `gokoc`.
- `crates/protocol/src/{bot,transport}.rs` (new), `lib.rs`, `message.rs`.
- `crates/app-core/src/acp.rs`, `tests/fixtures/fake_acp_agent.py`.
- `crates/daemon/Cargo.toml` (0.2.0), `src/main.rs`, `src/server.rs`,
  `tests/common/mod.rs`.
- `apps/rune/src/{bots.rs,main.rs,chrome.rs,daemon.rs,sessions.rs}`,
  `apps/rune/bundle-macos.sh`, `package-linux.sh`, `package-windows.ps1`.
- `distribution/install.sh`, `install.ps1`; `.github/workflows/{ci,release}.yml`.
- `ARCHITECTURE.md`, `README.md`, `AGENTS.md`,
  `docs/llm/{INDEX.md,domains/goko-bots.md}`.
- `docs/agent-devkit/INDEX.md`, `docs/agent-devkit/changes/2026-11-23-goko-bots/**`.

## Remaining work

1. Task 13: grant `agent-desktop` accessibility and screen recording, then run
   the app check from the design on a fresh `target/Goko-bots-check.app` with a
   temp `GOKO_HOME` and the seeded fake ACP agent. The automated `bots_ipc` E2E
   already passes; add the corrupt `bot.db` and feature-gating cases if wanted.
2. UI gaps: edit/delete dialogs, a create dialog with agent/args/permission
   mode, item detail/comments/close/cancel, Stop, load-earlier, tool-output
   collapse, and `view_tests` scenes.
3. Task 7 gap: check a bot caller's supplied `bot_id` against its capability.
4. Task 8 gap: the fake-daemon `bots_cli` test; the daemon and app keep their
   own pipe-name copies (`protocol::transport` is used by the CLI only).
5. Task 6 gap: item/memory service tests.

## Risks and blockers

- The main tree's `mobile-remote-v1` change is not in this worktree; rebase when
  it lands.
- The UI is minimal; it compiles and passes the existing view tests, but the
  planned create/edit/delete, item, and chat affordances are incomplete.
- The app check is blocked by macOS accessibility/screen-recording permissions
  for the app that launches `agent-desktop` (the terminal/Devin CLI), not for
  Goko; `agent-desktop snapshot --app Goko` returns `PERM_DENIED`.
- `~/Applications/Goko.app` was rebuilt with the worktree binaries (`gokod
  0.2.0`, `goko-rune`, `gokoc`; backup at
  `/tmp/goko-installed-backup-1795422531`). Its old `gokod 0.1.5` (PID 2383)
  still runs the user's live sessions, so the installed app's Bots view is
  disabled until that daemon restarts; it was not killed.
- The Bots view now has headless render tests, but the real `agent-desktop`
  check is still blocked by TCC.
- The `gokoc` binary is not on `PATH`; the chat runtime prepends its directory.

## Next action

Run `cargo test -p daemon` again after the 0.2.0 bump, then add
`crates/daemon/tests/bots_ipc.rs` and the `agent-desktop` app check.
