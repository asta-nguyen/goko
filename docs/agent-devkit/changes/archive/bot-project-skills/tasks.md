# Bot project skills tasks

## Design

[Bot project skills](design.md)

## Global Constraints

- Bots stays in the global header. A bot and team can be reused across
  projects; opening Bots does not bind either one to the editor.
- Personal links apply only to Home Chat. A Team Chat turn uses only
  its thread's project skills, if enabled.
- A thread discusses one registered project or is General. Its project is
  fixed after the first post. Neither the project nor the skill setting
  is exported in team presets.
- No link changes the chat working directory, permission mode or daemon
  capability.
- Do not send adapter-specific settings to custom launch commands, copy
  project config into bot homes, or replace an adapter to get native discovery.
- `gokod` 0.7.0 still gates the personal Skills section. Gate thread project
  controls and Home-only copy on `gokod` 0.8.0.

## Impact map

Entry: `apps/rune/src/chrome.rs::bots_button` opens global Bots. Current inputs live in `bots/team_form.rs::view`, `bots/team_chat.rs::{new_thread,send,chat_column}`, `bots/team_chat_start.rs::open`, and `bots/create.rs::settings_view`.
Flow: Rune's `State::active_project_in_view` supplies an eligible draft default, not a worktree. `BotTeamThreadPost` goes through daemon `Client::handle`, `BotService`, `TeamChat::post`, and `run_member_turn`. The member turn gets only the saved thread project when skills are enabled. Code setup uses `TeamChat::start_settings` for remembered checks and `WorktreeBranches` for base choices; `TeamRuns::start` and `TeamChat::set_target` reject a different project on a project-bound thread.
State changes: `TeamChat::post` saves `bot_team_threads.project_id` and `project_skills_disabled` with the first post. The project is immutable; the skill flag can be changed separately. Personal links, existing targets and preset formats stay intact. Rune holds unsent text with its conversation until Send.
External effects: bounded local reads, Claude skill-only roots, thread notifications, and a per-turn skill index. Preview and settings do not launch any worker; explicit code setup keeps its existing permission boundary.
Change candidates: `crates/protocol/src/{team,message}.rs`, `crates/bots/src/{schema,service,team_chat,chat,project_skills,team_runs}.rs`, `crates/daemon/{Cargo.toml,src/server.rs,tests/bot_skill_projects_ipc.rs,tests/bot_team_chat_ipc.rs}`, `Cargo.lock`, Rune Team Chat, team form, code setup and Bot Settings, and the Bots wiki.
Verification: on 2026-11-26 before source edits, `cargo test --locked -p daemon --test bot_skill_projects_ipc --test bot_team_chat_ipc` passed 23 tests and `cargo test --locked -p goko-rune bots` passed 72. After the change, exercise distinct Home, Thread and Worktree fixtures, fresh Rune UI, DeepSeek and Claude smoke, workspace checks, and the wiki validator.
Verified at: 2dd91172bcaedea113429884d8043fede7c74fe2

## Tasks

Tasks are listed in execution order. Numbers and results from the original
implementation are retained; Tasks 5-7 cover the project-first revision.

### Task 1 - Persist and preview linked projects

Files: new `crates/bots/src/project_skills.rs`; `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/lib.rs`, `crates/bots/src/service.rs::BotService`, `crates/protocol/src/bot.rs`, `crates/protocol/src/message.rs::Request`, `crates/daemon/src/server.rs::Client::dispatch`, new `crates/daemon/tests/bot_skill_projects_ipc.rs`.
Interfaces: produces the two owner requests and a bounded discovery operation that can scan a registered root or a trusted worker checkout.
Change: Append storage after the existing migrations (including the Coordinator target migration); link or unlink one registered local project per request, at most 20 links per bot, with deletion cleanup. List returns linked projects and optional preview. Use the existing project store, validate the selected root before adding a new link, and implement the discovery order, metadata, limits and containment from the design.
Verify: `cargo test -p bots` covers source precedence, filename and metadata validation, duplicate names, bounds, unavailable roots and symlinks. `cargo test -p daemon --test bot_skill_projects_ipc` covers readonly preview, link/unlink idempotency, concurrent links to distinct projects, cap, stale links, deletion, restart, old bots and capability refusal; reaching Skills IPC does not launch an agent.
Progress: done
Result: `cargo test -p bots` passed 240 tests (including the new discovery, native-root, checkout-isolation, thread-context, and delivery tests); `cargo test -p daemon --test bot_skill_projects_ipc` passed 5 tests covering preview without linking, idempotent link/unlink, restart and project removal, the atomic 20-link cap, capability refusal, Home index replacement, and a pinned project-run index.

### Task 2 - Deliver skills to the right session and checkout

Files: `crates/bots/src/project_skills.rs`, `crates/bots/src/chat.rs::TurnOrigin`, `crates/bots/src/acp_driver.rs::start`, `crates/bots/src/launch.rs`, `crates/app-core/src/acp.rs::Connection`, `crates/bots/src/team_runs.rs`, Coordinator `crates/bots/src/team_workers.rs`, `crates/app-core/tests/fixtures/fake_acp_agent.py`, `crates/daemon/tests/bot_skill_projects_ipc.rs`.
Interfaces: consumes Task 1 and the Coordinator worker/lead turn contract; produces the current per-turn skill context and built-in Claude-only launch metadata.
Change: Read linked source IDs when sending a chat turn. Give the chat a bounded replacement index, including after unlink, without changing the working directory. On Claude only, prepare skill-only links in `GOKO_HOME/bot-linked-skills` and pass the managed directory through `additionalRoots` on session/new and session/load. Refresh stale native roots before the next turn, preserving history and falling back to the index if preparation fails. For workers, use only the trusted run checkout and prompt for applicable repo instructions and named skills there. Keep the legacy PM stage unchanged.
Verify: `cargo test -p app-core acp` and `cargo test -p daemon --test bot_skill_projects_ipc` cover the two session request shapes, fallback for custom/other adapters, error fallback, no cwd or permission change, unlink on a live Home chat, Team Chat isolation between bots, and a worker brief naming a fixture skill whose contents differ between the pinned checkout and the live project.
Progress: done
Result: `cargo test -p app-core acp` passed 52 tests, including `_meta.additionalRoots` on both `session/new` and `session/load`; the daemon skill tests cover a custom adapter receiving no session metadata, Home index replacement after unlink, and a project run seeing only its pinned checkout. A bots unit test confirms a team thread's skill context carries only its project and becomes empty after opt-out; that context is passed to the team turn for built-in Claude. Observed native fixture smoke: the offered Devin default (GPT-6 Sol/XHigh, no model ID typed) returned `GOKO-VERIFY-ONLY-7319` in Home Chat and in the project Team thread, exactly two prompts. This is not the required named DeepSeek V4.1 smoke, and Claude native-root removal was not observed.

### Task 5 - Pin the thread project and resolve skills

Files: `crates/protocol/src/team.rs::TeamThread`, `crates/protocol/src/message.rs::Request`, `crates/bots/src/schema.rs::MIGRATIONS`, `crates/bots/src/service.rs::BotService`, `crates/bots/src/team_chat.rs::TeamChat` and `run_member_turn`, `crates/bots/src/chat.rs::TeamDirectory`, `crates/bots/src/project_skills.rs`, `crates/bots/src/team_runs.rs::TeamRuns::start`, `crates/daemon/src/server.rs::Client::handle`, `crates/daemon/tests/{bot_skill_projects_ipc,bot_team_chat_ipc}.rs`.
Interfaces: optional project and skills opt-out on `TeamThread` and first post, plus the owner-only preview and toggle requests in the design. Reuse `BotSkillProject`, the registry and discovery.
Change: Save a validated immutable project and the opt-out before waking the lead. No migration backfill, history changes, or worker launch. Replayed first posts never reconfigure anything. Resolve the saved project for each Team Chat turn; preserve the existing Home, pinned worktree and isolated PM sources. Give Team Instructions precedence over conflicting skill process, without changing the permission policy. Refuse a mismatched code project when starting a linked run or saving a target.
Verify: `cargo test -p daemon --test bot_skill_projects_ipc --test bot_team_chat_ipc` covers the same bot with distinct Home, A, B and General contexts; first post and replay across project/team; mentions; opt-out then on; unavailable and invalid projects; restart; capability refusal; target and start mismatch without side effects. Assert separate Team Instructions and project skill guidance in the prompt. Retain the existing checkout test and run `cargo test -p bots -p protocol`.
Progress: done
Result: `cargo test -p daemon --test bot_team_chat_ipc` passed 23 tests, including project pinning, an exact first-post retry after the owner turned skills off (the setting stayed off and no extra lead turn ran), a first-post retry that omitted the original project refused, an ordinary later-post retry accepted, a different project refused on replay or a later post, Home/A/B/General skill isolation, opt-out then on, invalid and unavailable projects, and code-target/run refusal without side effects. `cargo test -p bots` passed 240 tests.

### Task 6 - Guide team setup and project-first chat

Files: `apps/rune/src/bots/team_chat.rs::{new_thread,send,chat_column,thread_row}`, `apps/rune/src/bots/team_form.rs::{add_member,take_created_bot,view}`, `apps/rune/src/bots/project_skills.rs::view` and preview rendering, `apps/rune/src/bots/state.rs` (reply routing if needed), `apps/rune/src/daemon.rs` (feature gate), `apps/rune/src/view_tests.rs`, `crates/daemon/Cargo.toml`, `Cargo.lock`.
Interfaces: consumes Task 5 and `State::active_project_in_view`. Reuse the existing project registry, team sidebar, create-bot flow and Skills styling. Thread project UI requires `gokod` 0.8.0.
Change: Offer a first-team path with an editable first-member lead and optional settings. On New thread show the valid active project or guide the owner to select one or General. Prefill skills for that project, show a preview and opt-out without a second picker. Keep a thread's project, draft and async requests separate; show the editor mismatch and a labelled new-thread action. Keep old daemon forms and routing compatible. Do not duplicate the global Bots entry.
Verify: `cargo test -p goko-rune bots` covers first team, create-bot return, an unchanged edited/imported lead, no active or missing project, prefilled A at first post, General, unsent A text preserved but not sent in B, mismatch and new B draft, late replies, preview/toggle, and old-daemon payloads. Inspect the controls in normal and narrow headless Rune views, then in Goko Dev with an isolated home when macOS permits.
Progress: in_progress
Result: `cargo test -p goko-rune bots` passed 83 tests, including the first-team path with an optional settings disclosure and first-member lead default, create-bot return, editor prefill, project context, per-project draft isolation, preview/toggle requests, 0.7.0/0.8.0 gating, an old-daemon post payload without the new fields, and a narrow Settings layout. Native Goko Dev PID 81278: Add Project registered both disposable projects; `Verify Team` defaulted its first member to Lead; the A thread stayed pinned to `disposable-project` while the editor moved to `disposable-project-b`, showing `Thread: disposable-project · Editor: disposable-project-b` and `New thread for disposable-project-b`; at 760 px the labels and Skills control stayed visible; the B draft showed `Project: disposable-project-b` and `Skills from disposable-project-b · Chat only` with an unsent `unsent B draft` and no Send activation. Keyboard focus remained unobservable: after repeated Tab presses, `find --state focused` returned zero matches. Task 6 stays in progress for that native keyboard criterion.

### Task 7 - Prefill and confirm code setup

Files: `apps/rune/src/bots/team_chat_start.rs::{open,pick_project,on_branches,reply,submit,view}`, `apps/rune/src/bots/team_chat.rs` (code and permission cards), `apps/rune/src/view_tests.rs`.
Interfaces: consumes the pinned project from Task 5 and its UI from Task 6. Reuses `BotTeamThreadStartSettings`, `WorktreeBranches`, the existing checks parser and owner confirmation. The Coordinator target sheet must carry this context when it replaces Start; no new orchestration actions in this change.
Change: Use the thread project in code setup and show **Chat only** until configured. Prefill same-team/project settings, or suggest the primary checkout branch and existing manifest-based checks. Mark where values came from. Leave missing fields empty with a next step. Keep trust off until the owner confirms the displayed project, branch and checks, and clear trust when they change. Show the actual run's destination on progress and permission cards.
Verify: `cargo test -p goko-rune bots` covers A with editor on B, valid and vanished saved refs, no saved checks, folder/no eligible branch, commands left blank when unknown, editable suggestions, trust reset, old async results ignored, and run/permission cards from earlier projects still naming their own targets. Keep General's explicit project picker and existing run actions working.
Progress: done
Result: `cargo test -p goko-rune bots` passed 83 tests, including code setup retaining the thread project with the editor on another project, the bound project shown without a second picker, trust cleared when the branch changes, and a run card retaining its own project.

### Task 3 - Add Skills to Bot Settings

Files: `apps/rune/src/bots.rs`, `apps/rune/src/bots/create.rs::settings_view`, `apps/rune/src/bots/state.rs`, new `apps/rune/src/bots/project_skills.rs`, `apps/rune/src/daemon.rs`, `apps/rune/src/view_tests.rs`, `crates/daemon/Cargo.toml`, `Cargo.lock`.
Interfaces: consumes Task 1 views and actions, uses the existing local project list, and gates on daemon 0.7.0.
Change: Put a Skills section in the existing Bot Settings form with a visible **Link a project** button, a project/skill preview showing what linking means, and a link confirmation. Show linked source names, read-on-demand delivery when applicable, unavailable projects, and unlink. Keep the existing bot form and Teams UI intact.
Verify: `cargo test -p goko-rune bots_skill` covers old daemon gating, preview without saving, link and unlink, read-on-demand UI and unavailable projects. Inspect headless snapshots at a normal and a narrow window size. Use `agent-desktop` to check the fresh Goko Dev window only, with fixture data and no physical input unless authorized.
Progress: done
Result: `cargo test -p goko-rune bots` passed 83 tests, including Settings gating on 0.7.0, preview without linking, link and unlink request shapes, unavailable projects, and a 760 px Settings layout. Native Goko Dev PID 81278 with the disposable project: **Link a project** opened a preview with a **Link** action and no linked row before saving; Link produced **Unlink**; Unlink removed it; relink produced **Unlink** again. No source or docs were edited for this evidence.

### Task 4 - Prove the real flow and document it

Files: `docs/llm/domains/goko-bots.md`, `docs/llm/INDEX.md`, `AGENTS.md`.
Interfaces: consumes Tasks 1-3 and 5-7. The combined lead-to-worker exact-commit smoke also needs the separate Coordinator worktree flow.
Change: Run the two real-provider checks in the design against the new source routing, then reconcile the delta and record only the observed behavior, daemon version, and verification commands. Report the combined Coordinator check separately if that dependency is still missing.
Verify: `cargo fmt --all -- --check`, `cargo clippy --workspace -- -D warnings`, `cargo build --workspace`, `cargo test --workspace`, and the wiki validator. Record separately the real bot behavior, what was visible in the window, and any GUI interaction blocked by host permissions.
Progress: in_progress
Result: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo build --workspace` passed. `cargo test --workspace` passed 2,258 tests with 0 failed and 15 ignored. The wiki validator checked 11 files and 107 requirements with 0 errors and one pre-existing near-duplicate-slug warning for `BOT-chat` and `BOT-chat-file-links`. Observed native fixture smoke: the offered Devin default (GPT-6 Sol/XHigh, no model ID typed) returned `GOKO-VERIFY-ONLY-7319` in Home Chat and in the project Team thread, exactly two prompts; native Add Project and Skills preview/link/unlink were also observed on PID 81278. This is **not** the required named DeepSeek V4.1 smoke, and Claude native-root removal and the separate pinned Project run were not observed. The combined lead-started Worker and exact-commit check still depends on the open Coordinator change, so Task 4 stays in progress.

## Files inspected, no change

- `crates/app-core/src/projects.rs` and `crates/app-core/src/store.rs` - the registry supplies IDs and roots; no second project registry.
- `apps/rune/src/chrome.rs` and `apps/rune/src/sessions.rs` - the global Bots entry and workspace-scoped active project already exist.
- `crates/app-core/src/worktrees.rs` - branch lists already identify the checkout using each branch.
- `crates/bots/src/team_presets.rs` - portable team files carry no local skill links.
- `docs/agent-devkit/changes/bot-team-coordinator/tasks.md` - existing approval and Task 1 diff are separate from this change.

## Approval Gate

Status: approved

## Decision Log

- 2026-11-25: Owner approved the design, tasks, and delta together ("implement di").
- 2026-11-25: Owner chose one skill project per Team Chat thread and personal links for Home Chat ("ok do lam theo may di"). This revision adds thread persistence and owner IPC, changes Team Chat routing, and is pending approval of the revised files.
- 2026-11-26: Owner approved the revised design, tasks and delta together. Keep Bots and Teams global and bind the project to the thread, not the bot. Prefill a visible project, scope skills and code setup to it, and require explicit approval for code.
