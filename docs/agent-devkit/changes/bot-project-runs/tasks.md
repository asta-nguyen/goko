# Bot project runs tasks

## Design

[Bot project runs](design.md)

## Global Constraints

- First slice of Phase 2: owner-started, single-turn project runs for registered local Git projects. A project run is one attempt to execute one brief on one project. It has its own chat and checkout; it is not a Home chat or a bot-to-bot message.
- One start per request ID, one active project run per bot. Keep Home Chat and bot-to-bot messaging unchanged.
- No scheduled or bot-initiated runs, automatic retry, follow-up turns in the run chat, QA automation, multi-repo tasks, remote hosts, or automatic commit, push, merge, or cleanup.

## Impact map

Entry: `apps/rune/src/bots/project_runs.rs::submit` and owner IPC `bot.project_run.start`.
Flow: Rune Run on project form -> owner IPC -> `BotService::start_project_run` -> registered project and Git worktree -> ACP worker chat -> persisted run and transcript.
State changes: one reservation and worker chat per request, status, target and transcript in `bot.db`; read project registration from `goko.db`.
External effects: one Git branch and worktree under the daemon home, one ACP worker turn per run, normal worker permission requests and bot event stream.
Change candidates: protocol bot/message types; bots schema/store/service/chat and project-run lifecycle module; app-core worktree helpers; daemon IPC/version; Rune bot views/state/gate; Bot wiki delta and regression tests.
Verification: real daemon in a temp home, real Git and fake ACP; Rune view harness; workspace build, fmt, Clippy and tests; wiki validator; real ACP smoke with isolated Goko Dev.
Verified at: 7922a3665632270a824c5c0cbae2a8bd0f56a39a

## Tasks

### Task 1 — Persist and authorize project runs

Files: `crates/protocol/src/bot.rs::BotProjectRun`, `crates/protocol/src/message.rs::Request`, `crates/protocol/src/message.rs::Event`, `crates/bots/src/schema.rs`, `crates/bots/src/store.rs::BotStore`, `crates/bots/src/project_runs.rs::ProjectRuns`, `crates/bots/src/service.rs::BotService`, `crates/daemon/src/server.rs::Client::dispatch`, `crates/daemon/src/main.rs`, `crates/daemon/Cargo.toml`, `crates/daemon/tests/bots_ipc.rs`.
Interfaces: three owner-only `bot.project_run.*` calls from the design and `bot.project_run.changed`; run record/status and internal reservation keyed by caller-supplied UUID; one active slot per bot. Expose worker chat through the run record, not by adding a new Home chat selector.
Change: open the existing project registry when resolving a project ID; validate target/ref/brief/criteria/paused state and reserve the creation plan and worker chat atomically; prevent mismatched UUID reuse and parallel admissions from different request IDs; make run records and journals reopenable, refuse bot deletion while a run is active, and gate the new protocol feature at 0.4.0. Keep old Home IPC available.
Verify: `cargo test -p daemon --test bots_ipc project_run` covers invalid and paused starts, owner approval boundary (capability refused), same/different-input replay, parallel start refusal, and persisted record retrieval; `cargo test -p bots` covers migration and restart-read of an existing bot database.
Progress: done
Result: `cargo test -p daemon --test bots_ipc project_run` passed all six cases; the workspace bots suite passed the schema migration and reopen checks.

### Task 2 — Execute and recover a worktree worker

Files: `crates/app-core/src/worktrees.rs::create`, `crates/bots/src/project_runs.rs::ProjectRuns`, `crates/bots/src/chat.rs::ChatManager`, `crates/bots/src/chat.rs::run_turn`, `crates/bots/src/preamble.rs`, `crates/bots/src/service.rs::BotService`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, `crates/daemon/tests/bots_ipc.rs`.
Interfaces: consume the saved run and worker chat from Task 1; reuse the worktree module, turn journal, ACP runtime, and existing permission/cancel/history calls; permit a worker turn only through the project-run lifecycle.
Change: create at the pinned base without setup or checkout hook, use the dedicated checkout as worker cwd, apply the effective permission mode, omit the bot capability, and surface failure instead of falling back. On restart reconcile saved terminal output or mark interrupted without retry; preserve any checkout and transcript, including after worktree or agent errors. Do not auto-clean up branches or paths.
Verify: `cargo test -p daemon --test bots_ipc project_run` covers repo A while repo B exists, base pin, hook suppression, successful and failed launch, no capability, permission wait/Stop, refusal to send a normal message to a worker chat, and restart before and during prompt processing including terminal-journal reconciliation; preserve A root and B and admit no duplicate execution. `cargo test -p app-core worktrees` covers the existing worktree surface and scoped hook behavior.
Progress: done
Result: Six daemon IPC cases passed against real Git, including both Preparing and Running restart paths, plus worktree rollback avoidance and launch failure. A real ACP worker changed only the disposable worktree, made its regression pass, and the saved transcript and diff survived daemon restart.

### Task 3 — Expose the workflow in Rune and document it

Files: `apps/rune/src/bots.rs::workspace`, `apps/rune/src/bots/state.rs::BotsState`, `apps/rune/src/bots/chat.rs::view`, `apps/rune/src/bots/project_runs.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/view_tests.rs`, `docs/llm/domains/goko-bots.md`.
Interfaces: use the project/branch sources and the paths validated by the existing editor navigation; reuse the chat renderer for a worker transcript without a composer; use the IPC and events from Tasks 1-2.
Change: implement the explicit project/base form, safe disconnection replay, run list and state-specific detail, validated Open worktree, Stop, old-daemon fallback, and bot deletion warning. Merge the delta; document the project-run flow without treating a finished turn as review or acceptance.
Verify: `cargo test -p goko-rune bots` covers the form, target selection independent of the editor, old daemon fallback, run status/history, and unavailable checkout. Wiki validator reports zero errors and warnings. Smoke in isolated `goko-dev --worktree .` with a real agent and disposable repos, switching the editor to B before assigning A; inspect A's worktree diff and the unchanged A/B checkouts, then verify history after daemon restart. Native layout requires accessibility evidence or a user check if macOS denies access.
Progress: todo
Result: Rune view harness and wiki validation passed. The updated isolated Goko Dev bundle is available. macOS Accessibility and Screen Recording denied native-window inspection; switching the native Editor to the other project and clicking Open worktree still need a visual check.

## Files inspected, no change

- `crates/app-core/src/projects.rs::project_root` and `::project_checkout` - current registered-project and checkout validation.
- `crates/app-core/src/store.rs::Store::open` - the registered project store already lives under the same daemon home.
- `apps/rune/src/editor/backend.rs` - existing project list and worktree ref sources.
- `apps/rune/src/editor/worktree_form.rs` - existing project-scoped base selector conventions.

## Approval Gate

Status: approved

## Decision Log

None.
