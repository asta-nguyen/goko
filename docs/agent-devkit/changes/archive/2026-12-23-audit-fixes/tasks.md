# Audit fixes (2026-12-23)

Fixes from the whole-repo audit of 2026-12-23. Each task is one finding; the number is the
finding's number in that audit. Branch: `fix/audit-findings`. Baseline before the first
edit: `cargo clippy --workspace --all-targets -- -D warnings` clean.

## Approval Gate

Requested by the user on 2026-12-23 ("plan the fixes, Haiku and Sonnet 5.5 workers fix,
the lead session owns the final result").

## Tasks

Workers own disjoint files, so they run in parallel in one tree.

| Group | Model | Files | Findings |
|---|---|---|---|
| A | Sonnet | `crates/daemon/src/server.rs`, `session.rs` | 1 (reply too large ends the connection), 9 (capability checked only at hello), 12 (slow bot requests block the reader), 13 (unbounded input queue), 14 (shutdown without hangup) |
| B1 | Sonnet | `crates/bots/src/chat.rs` | 2 (`cap_body`), 3 (Home turn cannot time out or stop), 8 (queued owner messages lost at shutdown), 16 (remembered permission ignores `rawInput`) |
| B2 | Haiku | `crates/bots/src/store.rs`, `service.rs` | 1 (byte budget for a history page), 15 (rename with an edited SOUL.md), 20 (dead task-step wrappers) |
| C1 | Haiku | `crates/app-core/src/lsp.rs`, `claude_profile.rs` | 4 (stderr tail cut inside a character), 11 (MCP temp file name) |
| C2 | Sonnet | `crates/app-core/src/usage_collect/`, `activity.rs`, `worktrees.rs`, `usage.rs`, `agents.rs`, `projects.rs` | 10 (usage record per account), 18 (rollout meta cache), 19 (`worktrees::list`), 20 (dead code in app-core) |
| D | Sonnet | `apps/rune/src/main.rs`, `daemon.rs` | 7 (failed tabs read overwrites the layout), 17 (client wedges on a daemon that stops reading) |
| E | Haiku | `crates/rune-kit/src/`, `crates/cli/src/`, `.github/workflows/release.yml` | 20 (unused rune-kit modules, unused `gokoc` helpers), 6 (write token only on the publish job) |

Each fix carries one test that fails without it, where the logic is not trivial.

## Not in this change (the user decides)

- 5: worktree removal passes `--force` and takes no exclusive lock, against
  `ARCHITECTURE.md`. Either the code or the document changes.
- 6: signing `latest.json` and verifying it in the app needs a release key.

## Final check

`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, then the wiki pages under `docs/llm/domains/` and
`ARCHITECTURE.md` for every changed behavior.

## Result (2026-12-24)

All seven groups landed on `fix/audit-findings`, uncommitted. Final run on the combined
tree: `cargo fmt --all -- --check` clean, `cargo clippy --workspace --all-targets -- -D
warnings` clean, `cargo test --workspace --no-fail-fast` 2,462 passed, 0 failed.

Changes the lead made on review:

- 17: the client waits up to 2 s for room in its write queue before it treats the
  connection as lost. A send that never waits would end the connection on any burst of
  more than 64 commands, because the client runs on a single-thread runtime.
- 1 and 2: the message cap is 512 KiB, not 1 MiB, so one capped message fits a frame, and
  a row stored before the cap worked is read back as `{"truncated": true}`.
- 10: the account a Claude usage record belongs to is kept beside the record
  (`usage/collected/claude.account`), so a restart under another account drops it too.
- 20: the five team-task wrappers in `crates/bots/src/service.rs` stay. They are the only
  users of `Move::Complete` and `Move::Fail`, so they are the dispatcher's unfinished
  half, not dead code. `rune-kit`'s `mermaid.rs` stays; `markdown/render.rs` uses it.

Tests added without a way to fail first: none for 12, 13 and 14 (the harness has no child
that ignores its terminal or SIGTERM). `code_index::tests::remove_orphans_deletes_missing_checkouts_only`
failed once on a loaded machine with "Directory not empty" and passed on every rerun; no
file of this change is on its path.

Wiki: `ARCHITECTURE.md`, `docs/llm/domains/goko-bots.md`, `gokod-daemon.md`, `rune-chrome.md`.

## Findings 5 and 6 (2026-12-24, approved by the user the same day)

- 5: the app sends `--force` only when the confirmation did not call the worktree clean
  (`Req::RemoveWorktree { force }`), so Git refuses when a file was written after that
  reading. The daemon's shared launch lock is gone: nothing ever took its exclusive side.
- 6: no release signing yet. `distribution/install.sh` now says its checks catch a damaged
  download, not a replaced one, and on macOS the new app lands beside the old one before
  the swap.

Final run on the whole tree: fmt and clippy clean, `cargo test --workspace --no-fail-fast`
2,462 passed, 0 failed.
