# Bot team runs tasks

## Design

[Bot team runs](design.md)

## Global Constraints

- One team run uses one registered local Git project, one pinned base commit, and three distinct existing bots selected as PM, Dev, and QA. The roles add per-run instructions; they do not change the bots' Home settings.
- An owner can save multiple named presets for the fixed PM -> Dev -> QA pipeline, reuse bots across them, and share one preset at a time as a versioned JSON file. A preset never carries a run's target, checks, or approval.
- The daemon owns transitions. Agent text alone cannot start a stage, mark verification passed, or accept a result. Team turns receive no bot capability; Home Chat and standalone Project runs retain their current behavior.
- The pipeline may perform one automatic repair after a failed QA check. It never automatically pushes, merges, deletes a checkout, or repeats work whose execution is uncertain.
- No arbitrary workflow builder, schedule, multi-repo run, remote/mobile controls, live team sharing, marketplace, or Terminal work.

## Impact map

Entry: no existing source; planned entry: [design](design.md#interfaces) `bot.team_run.start`, `bot.team_preset.list` and `bot.team_preset.act` from Rune's Teams workspace (pending approval).
Flow: no existing flow; planned flow: Rune preset picker or JSON preview -> owner IPC -> local preset and optional new bots; Rune start -> owner IPC -> resolved roster and run state -> PM decision/owner answer -> Dev ACP worktree and validated commit -> detached QA checkout and captured checks -> QA decision -> owner acceptance (pending approval).
State changes: `bot.db` presets, import receipts, optional new bots and Home chats, team runs, action receipts, stage intents/outcomes, check records and active bot claims; read the registered project from `goko.db` (pending approval).
External effects: fresh bot homes on confirmed import, single user-selected JSON file on export, isolated ACP stage sessions, team Git worktrees and the retained candidate ref, owner-authorized test processes and streamed events (pending approval).
Change candidates: bot protocol/store/home allocation, private Team Presets, Team Runs and check execution modules, standalone-run and chat seams, app-core worktree/Git inspection, owner daemon IPC, Rune Bots UI and native file dialogs, team tests and wiki delta (pending approval).
Verification: real daemon and Git fixture with controlled ACP; preset round-trip across isolated homes, workspace gates, wiki validator and native smoke with real Devin ACP and DeepSeek V4 Flash (pending approval).
Verified at: 7922a3665632270a824c5c0cbae2a8bd0f56a39a (baseline commit plus the current standalone Project runs worktree changes).

## Tasks

### Task 1 - Persist team runs and implement PM clarification

Files: `crates/protocol/src/bot.rs::BotTeamRun`, `crates/protocol/src/message.rs::Request` and `::Event`, `crates/bots/src/schema.rs`, `crates/bots/src/store.rs::BotStore`, new `crates/bots/src/team_runs.rs`, `crates/bots/src/service.rs::BotService`, `crates/bots/src/project_runs.rs::ProjectRuns`, `crates/bots/src/chat.rs::ChatManager`, `crates/bots/src/acp_driver.rs::apply_options`, `crates/daemon/src/server.rs::Client::dispatch`, new `crates/daemon/tests/bot_team_runs_ipc.rs`.
Interfaces: owner-only start/list/open/act for an ad hoc roster, stage evidence open and revision event as specified in the design; private stage admission takes a resolved roster snapshot and check list, with preset resolution wired in Task 4. Run mutations take request identity and expected revision.
Change: reserve the canonical target, roles, checks and unique stage intent; serialize bot claims with standalone project starts and block deleting assigned bots while a run is live. Send a permission-scoped PM turn without a bot capability, enforce explicit model and effort selection, parse only its bounded final decision, persist questions/answers and dispatch no Dev until valid ready. Implement action replay, conflict checks, stage settlement, and recovery without replaying a prompt. Preserve old chat and project-run behavior.
Verify: `cargo test -p bots` covers migration, state invariants, stage-result deduplication and recovery. `cargo test -p daemon --test bot_team_runs_ipc` covers invalid/busy/paused starts, refused permissions and unavailable model or effort, duplicate start/actions, stale revision/question, incomplete brief blocking Dev, clear brief requiring no answer, invalid PM result, interrupted PM and preserved clarification.
Progress: todo
Result: none

### Task 2 - Deliver a Git candidate and capture checks on its SHA

Files: `crates/bots/src/team_runs.rs`, new `crates/bots/src/team_checks.rs`, `crates/bots/src/chat.rs::ChatManager`, `crates/app-core/src/worktrees.rs::create_inner`, `crates/app-core/src/git_view.rs::diff`, `crates/app-core/src/platform.rs::ChildJob`, `crates/daemon/tests/bot_team_runs_ipc.rs`.
Interfaces: consume a frozen PM brief and typed continuation from Task 1; produce a Dev delivery and check records keyed to the stage attempt and full candidate SHA. Use a hosted command only if it is in the owner's saved argv list; no command or path can arrive through agent output.
Change: run Dev in a fresh branch checkout at the attempt base; validate its local commit/ancestry, cleanliness and changes before pinning the object. Create and validate the detached QA checkout. Run the agreed checks from the detached checkout with bounded evidence, scoped environment and deadlines; resolve the executable without searching the checkout or invoking an implicit interpreter. Persist each process outcome and do not silently reuse old successes or start unchecked commands. Wire stop and interruption through the existing process ownership primitives; preserve branches, paths and output. Expose the pinned base-to-candidate diff, with existing bounded Git-output semantics.
Verify: `cargo test -p app-core worktrees` covers detached SHA and no fallback. `cargo test -p bots` covers bounded stdout/stderr, env policy, timeout and stop. `cargo test -p daemon --test bot_team_runs_ipc` covers no commit, dirty or wrong branch, exact full SHA and distinct check cwd, fail/skip, missing executable, tracked tree mutation and post-launch interruption; root/base stay untouched and no push or merge runs.
Progress: todo
Result: none

### Task 3 - Close the QA, repair, and acceptance loop

Files: `crates/bots/src/team_runs.rs`, `crates/bots/src/team_checks.rs`, `crates/bots/src/chat.rs::ChatManager`, `crates/daemon/tests/bot_team_runs_ipc.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`.
Interfaces: consume the retained candidate and per-invocation results from Task 2; attach a bounded QA decision to the current candidate; implement the existing `continue`, `stop`, and `accept` action semantics across all phases.
Change: QA reviews the saved criteria, diff and captured outcomes without edit permission; only matching clean checkout, complete zero-exit evidence and a valid pass reach Ready for review. Send ordinary test failure or QA rejection back to Dev once for a new commit and independent rerun; block on ambiguous delivery, infrastructure failure, invalid decision or exhausted repair. Fence stale completions and revalidate the branch and SHA at accept; record acceptance without modifying Git.
Verify: `cargo test -p daemon --test bot_team_runs_ipc` covers a false pass, two distinct SHA evidence records across repair, retained histories, capped repairs, malformed/blocked QA, duplicate/stale completions, pending versus interrupted recovery, stopping and moved-candidate acceptance refusal. Existing `bots_ipc` regression tests remain green.
Progress: todo
Result: none

### Task 4 - Persist and transfer multiple Team presets

Files: new `crates/bots/src/team_presets.rs`, `crates/bots/src/team_runs.rs`, `crates/bots/src/service.rs::BotService`, `crates/bots/src/store.rs::BotStore`, `crates/bots/src/home.rs::BotsHome`, `crates/bots/src/schema.rs`, `crates/protocol/src/bot.rs`, `crates/protocol/src/message.rs::Request`, `crates/daemon/src/server.rs::Client::dispatch`, new `crates/daemon/tests/bot_team_presets_ipc.rs`, `crates/daemon/tests/bot_team_runs_ipc.rs`.
Interfaces: owner-only preset list and typed actions from the design; strict bounded v1 JSON; private roster resolution feeds Task 1 with a snapshot only at the requested preset revision. Import returns a durable receipt for the confirmed payload. The daemon takes bytes or typed data, never a file path.
Change: support named presets referencing shared local bots and per-role guidance; save, revise and remove without mutating the linked bots or historical runs. Reject incomplete or stale selections; never bind a missing role by name. Export only allowed fields; preview without mutations, probes or launches. Reuse bot validation and insertion for atomic three-bot creation with fresh Home chats and local permissions. Serialize name admission with single-bot writes, reserve bot homes exclusively, refuse collisions at confirmation, and fence duplicate imports with a receipt. Show invalid options as needing setup without sending a prompt or silently falling back.
Verify: `cargo test -p bots` covers migration, exclusive home creation, normalized name races and rollback on a seeded-home or store failure. `cargo test -p daemon --test bot_team_presets_ipc` round-trips between temporary homes and covers owner-only access, exact export allowlist, two presets reusing bots, remove/missing-role persistence, malformed/oversized/unsupported/duplicate-key files, permission/command fields refused, unsupported role agents, no launch on preview or confirm, stale revision, collision, replay and a failed batch leaving no partial roster. Team-run IPC verifies that later preset changes do not rewrite an admitted run and that unavailable imported options do not send an agent prompt.
Progress: todo
Result: none

### Task 5 - Surface Teams in Rune and verify the portable workflow

Files: `apps/rune/src/bots.rs::workspace`, `apps/rune/src/bots/state.rs::BotsState`, new `apps/rune/src/bots/team_runs.rs` and `apps/rune/src/bots/team_presets.rs`, `apps/rune/src/daemon.rs::Daemon`, `apps/rune/src/view_tests.rs`, `crates/daemon/Cargo.toml`, `docs/llm/domains/goko-bots.md`.
Interfaces: use the run/attempt reads, revision event, preset reads and typed actions; reuse project selection, history rendering, permission prompts, agent options and Rune's native file dialogs. Gate Teams on the supported daemon version without changing older Bots navigation.
Change: show Presets and Runs even when no bot is selected. Support preset editing, save from a run form, starting with a preset or an ad hoc roster, import review and explicit local setup checks, exact export preview and new-file saving. The run form asks for local project/base, brief and approved argv; the timeline shows questions, permissions, blocked/interrupted states, repair history, evidence and pinned diff. Bind actions to the displayed revisions and candidate. After checks, merge both wiki requirements.
Verify: `cargo test -p goko-rune bots`, `cargo fmt --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, and wiki validation. In isolated Goko Dev, save two presets with the same roster, export one and import it in a second home; verify the existing-file and cancel paths. Run the coupon scenario from the imported preset with Devin ACP and `deepseek-v4-flash-high` for PM, Dev and QA; select the local target and check in the receiver, then inspect native question/answer, handoff SHA and evidence, unchanged root, no model fallback and no automatic push or merge.
Progress: todo
Result: none

## Files inspected, no change

- `crates/app-core/src/projects.rs::git_checkout` - validates a registered checkout.
- `crates/app-core/src/git_write.rs::commit` - existing editor commit runs hooks and reports a short object ID; team acceptance must inspect a full ID, without committing on the owner's behalf.
- `crates/bots/src/acp_driver.rs::start` and `crates/app-core/src/acp.rs::Connection::connect_project_worker` - reuse the isolated launch path that strips bot capability environment.
- `crates/bots/src/options.rs::OptionsProbe::get` - reads live provider options by launching a temporary session; not called by import preview or confirmation.
- `apps/rune/src/nested_import.rs::start_add_project` - existing native picker and callback pattern.
- `docs/agent-devkit/changes/bot-project-runs/design.md` - standalone project-run policy remains unchanged.

## Approval Gate

Status: pending

## Decision Log

- 2026-11-25: Interpret the owner's go-ahead as PM asking only about material ambiguities, with no mandatory owner brief approval when the brief is complete. The joint implementation gate remains pending.
- 2026-11-25: Use Devin ACP with DeepSeek V4 Flash for real-agent smoke, as requested. The three test bots in isolated Goko Dev each answered a short Home Chat prompt with no model-fallback warning. This verifies the test roster, not the team pipeline.
- 2026-11-25: Expand the design to multiple named presets for the same fixed pipeline and versioned JSON transfer of one preset. Import creates a new local team without copying access or launching work. Run inputs and evidence stay local. Revised joint approval is pending.
