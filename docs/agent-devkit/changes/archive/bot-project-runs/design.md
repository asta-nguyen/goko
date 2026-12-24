# Bot project runs

## Goal

Let the owner send one coding task to a reusable bot, select exactly which local Git project it should work on, and inspect its work after it finishes or is interrupted.

## Scope

- First slice of Phase 2: owner-started, single-turn project runs for registered local Git projects. A project run is one attempt to execute one brief on one project. It has its own chat and checkout; it is not a Home chat or a bot-to-bot message.
- One start per request ID, one active project run per bot. Keep Home Chat and bot-to-bot messaging unchanged.
- No scheduled or bot-initiated runs, automatic retry, follow-up turns in the run chat, QA automation, multi-repo tasks, remote hosts, or automatic commit, push, merge, or cleanup.

## Behavior

### Start

1. In the selected bot's workspace, `Run on project` opens a form for `Project`, `Base branch`, `Task`, and `Done means`. The project and branch start unselected. Show the target checkout policy and the effective permission mode before Run. Use the existing project and branch sources for the pickers; allow a registered Git project even when a different project is open in the editor.
2. On Run, freeze the payload and generate a request UUID. The daemon resolves the registered project ID, validates the selected local or locally known remote-tracking ref, and resolves it to a commit SHA. There is no network fetch. The caller never supplies a filesystem path, arbitrary revision expression, or a shell command.
3. In one `bot.db` transaction, reserve the request ID and active-run slot and create the worker chat with the owner brief. Record the chosen project and ref, base SHA, and planned checkout path and branch before Git or ACP execution. Route the same request ID with identical inputs to the existing run, including after it becomes terminal. Refuse a mismatched payload under that ID.
4. Reuse the worktree module to create a fresh branch `goko/bot-<run-id>` under `GOKO_HOME/bot-worktrees/<run-id>`, rooted at the recorded SHA. Do not copy environment files or run Goko setup tasks; suppress Git's post-checkout hook for this creation only. Do not adopt an existing folder or branch or fall back to the main checkout.
5. Reuse the bot's ACP adapter, model, and effort. Open a new worker session with the new worktree as its working directory and send the brief and `Done means`. Use the bot's saved permission mode except that `Full access` becomes `Ask` if the adapter supports it; otherwise refuse this run and direct the owner to select a less permissive mode. Do not write bot instructions into the project; pass purpose and execution constraints as hidden context. Project-run sessions receive no Goko bot capability, so a run cannot use `gokoc` to propagate work. A worktree isolates Git changes, not OS permissions.

### Follow and inspect

- A persisted run begins `preparing` (including ACP startup). It becomes `running` when the worker starts processing the prompt, not when the request is saved. ACP permission waits, cancellation, and terminal outcomes use the existing turn runtime and journal. The visible terminal states are `ready_for_review`, `failed`, `cancelled`, and `interrupted`; an agent finishing normally means `ready_for_review`, not reviewed or merged.
- In `Project runs`, list the selected bot's runs newest first. The detail shows project, base ref/SHA, branch/path, status, and the streamed or persisted run transcript with permission controls. `Open worktree` selects the registered checkout in the existing editor when the checkout remains available. `Stop` is available when the worker turn is active, including while waiting for approval; it is not offered while Git is preparing.
- On restart, reconcile a nonterminal run against its worker journal. If the terminal journal entry already persisted, recover that outcome; otherwise mark the run `interrupted`, including during preparation. Keep any existing checkout and persisted output, keep the planned path even when creation's outcome is uncertain, and never start, retry, or resend automatically. Disconnected clients can reopen the saved run by listing it; if resubmitting the same form after a connection failure, reuse its request UUID.

## Edge cases

- Missing or unregistered project, plain folder, deleted or invalid base ref, empty brief or acceptance criteria, paused bot, or a second concurrent start with a different request ID: refuse before any Git work. Invalid input does not consume a run ID. Replaying a recorded request is a lookup, not a new admission.
- If worktree creation or ACP startup fails after admission, persist `failed` and a diagnostic. Never recursively delete partially created files, reset a branch, or launch from a different directory. Retry means a new, intentional `Run on project`, not replay of the old ID.
- If the selected checkout disappears or the registered project is removed after creation, preserve the run and transcript. Disable `Open worktree` if normal project/checkout validation fails; show the saved path and the reason.
- Pausing after start does not cancel the accepted run. Deleting a bot with an active run is refused until it reaches a terminal state. Deleting a bot after that uses the existing bot history deletion semantics, with a warning when it has project runs; it never removes their Git branches or worktrees.
- Capture an initial base SHA and checkout identity; do not treat a branch name, chat message, or adapter-reported completion as verification of the diff. QA against an exact commit, test evidence, and human acceptance remain a separate slice.

## Interfaces

- Add owner-only IPC `bot.project_run.start` (`request_id`, `bot_id`, `project_id`, `base_ref`, `brief`, `done_means`), `bot.project_run.list` (`bot_id`), and `bot.project_run.open` (`bot_id`, `run_id`). Start returns a persisted run record. Open returns the record and its worker chat snapshot. Publish `bot.project_run.changed` for run changes. Reuse existing chat history, permission answer, and cancel calls for the owned worker chat; ordinary `bot.chat.send` remains Home-only. Gate the new surface on `gokod` 0.4.0 without changing the existing Bots gate.
- `BotService` owns the project-run lifecycle and stores it in `bot.db`. Resolve project IDs from the existing `goko.db` project registry, not from a client path or copied project registry. Worktree and Git operations run off the daemon's IPC executor; Rune owns rendering, not run or checkout authority.
- Reuse the existing `worker` chat kind, ACP driver, run journal, and streaming events. Derive live work from run state plus the owned worker journal; no separate scheduler, new database, or generic agent orchestration module.

## Verification

- Real daemon IPC, temporary Git repos A and B, and the existing fake ACP fixture extended with a deterministic checkout edit: start for A, assert its base SHA and new worktree, assert A's root and B are untouched, and inspect the persisted run transcript. Cover invalid targets, rejection of capability callers, permission wait and Stop, repeat UUID with same and different payload, competing starts for the same bot, startup failure, and restart before and during prompt processing.
- Rune view tests: explicit project and base selection, submitted target independent of the editor's active project, pending/failed/interrupted labels, old daemon fallback, and worktree navigation only after validation.
- Verify workspace build, formatting, Clippy, tests, and wiki validation. Manually run one real ACP agent in an isolated Goko Dev home against a disposable repository with an intentional bug, with another project open. Inspect the changed file and diff only in the chosen worktree and confirm a daemon restart preserves its checkout and transcript. Record native window evidence or the specific permission blocker.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md)

## Previous work

- [Phase 1 and planned worker chats](../2026-11-23-goko-bots/design.md)
- [Bot-to-bot messages and requests](../../archive/2026-11-24-bot-to-bot/design.md)
