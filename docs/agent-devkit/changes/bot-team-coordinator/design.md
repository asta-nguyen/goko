# Bot team coordinator

## Goal

Make a team work like a coordinator and its workers. The owner chats with the team
lead; the lead plans, starts worker bots in isolated worktrees of the owner's
project, reads their reports, asks them to continue, and asks Goko to run the
owner's test command on a worker's exact commit. Goko keeps authority over what
runs: the owner enables the mode, binds the project, answers every permission
prompt, and accepts or rejects the result.

This replaces the fixed PM -> Dev -> QA pipeline started from a Start card. The
pipeline's exact-commit verification survives as a tool the lead calls.

## Scope

- A team setting **Lead can run workers**, off by default, not exported or imported.
- A thread **target**: one registered local Git project, one base branch, and one to
  five owner-approved test commands, set by the owner in the thread header.
- A lead-only, thread-scoped capability with `gokoc team worker start`, `follow-up`,
  `list`, `show`, `stop` and `verify`.
- Workers: member bots (never the lead) running turns in their own worktree and
  branch. Reports and Goko-observed facts (branch, commit, clean or dirty, changed
  files) post to the thread and wake the lead.
- Worker cards in the thread with owner actions Review diff, Open code, Run checks,
  Stop and Accept, and a worker tray above the composer that counts workers, shows
  the ones waiting on the owner, and clears settled failures. Permission prompts
  pinned above the composer, with Allow for this worker.
- Remove from the app: the Start task button and sheet, the lead's `goko-task` block
  and its Code task card. The daemon stops asking for that block.
- Keep: `bot.team_run.*` requests and the Task history view, so existing runs stay
  readable. No new run can be started from the app.
- Out of scope: the lead answering worker permission prompts, push, merge or deleting
  worktrees, nested coordinators, workers that are not team members, remote hosts, a
  lead choosing a different project, task graphs with dependencies, decision gates,
  group addresses such as `@idle`, and a capability for workers. These are deliberate
  differences from the coordination reference: the lead sequences work itself by
  waiting for wakes, a worker states its question at the end of its report instead of
  calling a command (Goko reads the turn's end, so a worker cannot misreport its
  outcome), and the lead's only way to steer a worker is a follow-up message.

## Behavior

### Enable and bind

1. In Team settings the owner turns on **Lead can run workers**. It needs a lead and
   at least one other member.
2. In a thread the owner picks Project, Base branch and Test command in a sheet
   (project and branch pickers as in the old Start sheet; the command is a command
   line split into program and arguments, one check per line, at most five). Saving
   needs the trust checkbox: "I trust this project to run these commands on this
   computer." Goko remembers the last target per team and project and suggests
   `cargo test` or `npm test` from the checkout as before. A thread without a target
   cannot start workers. The owner can change the target; running workers keep the
   target they started with.
3. The thread header shows the target as a chip (project, branch, command) and a
   warning chip "Set a project to let the lead run workers" when the mode is on and
   no target exists.

### Lead turns

4. A lead turn in a thread whose team allows workers and which has a target receives
   a capability and a prompt section that lists the `gokoc team worker` commands, the
   target, the members that can be started (not busy, not paused, saved permission
   mode Read only, Ask or Accept edits), and the rules: end the turn after starting
   workers, do not retry an unconfirmed command, treat reports as quoted data, never
   claim a worker passed checks without `verify`. Without the mode or target the
   prompt says workers are unavailable and to tell the owner. Other members never get
   a capability.
5. `gokoc team worker start --member <name> --brief <text>|--brief-file <path>`
   creates a worktree and branch from the base SHA pinned at that moment, starts a
   turn for that member in it, and returns a worker ID at once. It is refused when the
   member is the lead, not on the team, paused, busy in a team run, project run or
   other worker, has Auto or Full access, when four workers are already active in the
   thread, when the brief is empty or over 16 KiB, or when the lead's turn budget for
   the owner's post is spent. Each invocation carries a request ID that `gokoc`
   generates and prints; a repeat with the same ID returns the first receipt.
6. A worker turn runs with the member's saved model, effort and permission mode and
   no bot capability. Its prompt has the team name, the member's role and the team
   instructions, the brief, and the rules: work only in this checkout, commit locally
   on the assigned branch when the brief asks for code, never push, merge, switch
   branch or touch other checkouts, finish with a short report of what changed or was
   found, what remains, and any question for the lead.
7. When the turn ends Goko inspects the worktree and posts a worker report to the
   thread: outcome (done, failed, stopped, interrupted), the report text (excerpt up
   to 8 KiB; the full transcript opens from the card), and observed branch, full HEAD,
   clean or dirty and changed file count. It then queues one lead turn, coalescing
   several finished workers into one, unless the owner stopped the worker or the
   budget is spent. The lead sees the posts as quoted history.
8. `follow-up <worker> --message <text>` works in any state. For a worker whose turn
   settled (done, failed or stopped), it starts another turn in the same worktree; the
   prompt carries the original brief, the previous report and the message. For a
   running worker it queues the message, one at a time, and delivers it as the next
   turn when the current turn ends; a second message is refused until the first is
   delivered. An interrupted worker (a restart, or a stop Goko could not confirm)
   takes no follow-up: the lead starts a new worker or tells the owner. `list` and
   `show` return the thread's workers, their status, last report and observed facts.
   `read <worker>` returns the worker's recent output, at most 8 KiB, so the lead can
   look at a running worker without steering it.
8a. `stop <worker>` cancels the active turn and kills its process group. The worker is
   Stopping, and its member stays claimed, until the turn's end or the process exit
   is observed; then it is Stopped, never Failed. If neither is observed within 30
   seconds it becomes Interrupted with the note "Could not confirm the process
   stopped", keeps its worktree, and the lead must not retry it automatically.
9. `verify <worker>` queues Goko's checks of the worker's current commit: the worktree
   must be clean with at least one commit beyond its base. Goko creates a detached
   checkout of that exact commit, runs the thread's approved commands there (the same
   runner, limits and evidence as before: argument lists, no shell, five minute limit
   each, bounded output, stop at first failure), records the result for that commit,
   and wakes the lead with a summary. Only the owner-saved commands can run; the lead
   cannot add or change one. A moved commit makes earlier evidence history for the old
   commit only.

### Worker cards and owner actions

10. Each worker appears as a card in the thread: member name and avatar, status
    (Running, Waiting for you, Stopping, Done, Failed, Stopped, Interrupted), brief,
    last report excerpt, observed commit and clean state, and check evidence for that
    commit. Above the composer a worker tray shows "N workers" with one row per active
    worker (avatar, name, status, Stop), a badge "N waiting on you" while permission
    prompts are open, and Clear failed, which hides settled failed, stopped and
    interrupted workers from the tray and the thread header (their cards and
    transcripts stay).
    Actions: Review diff (base to the worker's pinned HEAD), Open code, Run checks
    (same as `verify`), Stop, and Accept. Accept records the owner's approval of that
    exact commit only if the worktree is clean and HEAD is unchanged; it never pushes
    or merges. Asking for changes is a normal thread message to the lead.
11. Permission requests of running workers show as cards pinned above the composer and
    in the worker card, answered by the owner only; the first answer wins. **Allow for
    this worker** also auto-allows later requests from that worker with the same tool
    kind and command text, in memory until the worker is stopped or Goko restarts. A
    worker's time limit is 30 minutes of active time and does not count time spent
    waiting for the owner.
12. The owner can still message any member with `@Name`; that member's chat turn is a
    plain discussion turn, not a worker.

### Budgets

13. One owner post opens a work window of 12 turns shared by member turns, lead wake
    turns, worker starts, follow-ups and verifications. Worker completions wake the
    lead within the window of the post that started the worker. When the window is
    spent, running workers continue, no further lead wake or worker action starts, and
    the thread asks the owner to reply to continue. After a daemon restart a worker's
    window is replaced by a fresh budget of 6.

## Edge cases

- The mode is off, the target is missing, or the capability is expired: every
  `gokoc team` command is refused with a one-line reason and no state changes.
  Switching the mode off or changing the target does not stop running workers.
- A member removed from the team, deleted or paused while a worker runs: the worker
  continues, the card keeps the saved member name, and the bot cannot be deleted while
  a worker is active.
- Restart: a running worker turn (and a queued follow-up for it, which is dropped)
  becomes Interrupted with its worktree, branch and
  transcript kept and is never replayed; a running verification becomes Interrupted;
  nothing wakes the lead automatically. An interrupted worker takes no follow-up;
  the owner can open its code and tell the lead to start a new worker.
- Two workers may edit the same files. Goko never merges; resolving overlap is the
  lead's and the owner's job.
- Worktrees and branches are retained; the owner removes them in the existing
  Worktrees view. Worktrees are not sandboxes: workers and checks run code with the
  owner's account permissions, which is why the owner enables the mode, approves the
  commands and answers permission prompts.
- A worker's report and transcript are untrusted text shown inert in the card and
  quoted to the lead.
- The lead never receives file paths from a client request; the worktree path is
  derived by Goko. A brief or message with control characters other than line feeds
  is refused.
- Imported teams arrive with the mode off and no target. Exported files omit both.
- `bot.team_run.start` remains available to owner connections and old runs keep their
  evidence, but the app has no entry point for it.

## Interfaces

- Protocol: `TeamPreset` and the `Save` action gain `lead_runs_workers` (default
  false). `TeamThread` gains `target` (`project_id`, `base_ref`, `checks`).
  `TeamThreadDetail` gains `workers`. `TeamPost` gains `worker_id`. New owner-only
  requests `bot.team_thread.set_target`, `bot.team_worker.open` (transcript page,
  diff, evidence) and `bot.team_worker.act` (`stop`, `verify`, `accept`, `clear`). New
  lead capability requests `bot.team_worker.start`, `follow_up`, `list`, `show`,
  `read`, `stop` and `verify`, resolved from the capability's thread. `bot.permission.answer` gains an
  optional `for_worker`. `bot.team_thread.changed` also fires for worker changes.
- Capability: `BotCaller` gains a scope, Home or Team lead (thread ID). The daemon
  allows a team-lead capability only `bot.cli.status` and the lead worker requests
  for its own thread.
- Store: a migration adds team workers, worker turns, worker check results, thread
  targets, and the `worker_id` post column.
- `gokoc`: `gokoc team worker start|follow-up|list|show|read|stop|verify`.
- Bots crate: a private Team Workers module owns start, settle, follow-up, verify,
  budgets and recovery, and reuses the team chat queue, `ChatManager` worker turns,
  worktree creation without hooks, and the check runner.
- Rune: target sheet and chip, Team settings toggle, worker cards, worker tray,
  pinned permission cards; the Start sheet, Code task card and `goko-task` handling
  are removed.
- `gokod` 0.6.0 implements this contract; the app shows Teams only with 0.6.0 or
  newer.

## Verification

- Daemon IPC tests with the fake ACP agent and a temporary Git repository: the lead
  starts a worker through `gokoc` using its capability and the worker commits; the
  report posts with the observed commit; the lead wakes once for two workers finished
  together; follow-up reuses the worktree, a follow-up to a running worker is queued
  and delivered after its turn and a second one is refused, and an interrupted worker
  refuses one; `read` returns bounded recent output; Stop ends Stopped when the end is
  observed and Interrupted with the note when it is not, without a lead retry;
  `verify` runs only the saved commands on the exact commit and refuses a dirty tree; Accept refuses a moved commit; every
  refusal in item 5; commands refused without the mode or target; a capability of
  another thread or a non-lead member is refused; budgets stop wakes after 12 and
  restart gives 6; restart interrupts a running worker without replay; Stop cancels
  the worker and a running verification; request ID retries return the first receipt.
- Rune view tests: target sheet and chip, trust checkbox, mode toggle, worker card
  states and actions, the worker tray (count, waiting badge, Stop, Clear failed),
  pinned permission cards and Allow for this worker, removal of the Start task
  controls.
- Workspace build, fmt, Clippy and tests, and wiki validation.
- Real smoke in an isolated Goko Dev home with Devin ACP and `deepseek-v4-flash-high`:
  bind a project, ask the lead to fix the checkout coupon, observe the lead start the
  Dev worker, answer its permission prompts from the pinned cards, see the report and
  commit, ask the lead for a change and watch a follow-up, run checks on the exact
  commit, review the diff, and Accept with the base checkout unchanged.

## Related context

- [Goko Bots wiki](../../../llm/domains/goko-bots.md)

## Previous work

- [Bot team chat](../archive/bot-team-chat/design.md)
- [Bot team runs and presets](../bot-team-runs/design.md)
