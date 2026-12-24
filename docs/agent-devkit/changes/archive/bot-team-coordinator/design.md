# Bot team coordinator

## Goal

Make a team work like a coordinator and its workers, following the coordination
reference closely. The owner chats with the team lead. The lead breaks work into
tasks with dependencies, starts workers (a team member, or an ad-hoc worker of any enabled agent) in isolated
worktrees of the owner's project, reads their reports and questions, steers them, gates tasks on decisions,
and asks Goko to run the owner's test command on a worker's exact commit. Goko keeps
authority over what runs: the owner enables the mode, binds the project, answers
permission prompts (unless the owner delegates that to the lead), and accepts or
rejects results.

This replaces the fixed PM -> Dev -> QA pipeline started from a Start card. The
pipeline's exact-commit verification survives as a tool the lead calls.

## Scope

- Team settings **Lead can run workers** and **Lead can answer worker permission
  prompts**, both off by default (the second needs the first), neither exported nor
  imported.
- Team settings **Worker defaults**: the agent, model, effort and permission mode of
  an ad-hoc worker. When the owner turns on **Lead can run workers** the app prefills the first enabled
  agent with its default model and effort and **Full access**, the owner's default
  for new bots; the daemon stores what it is given. Not exported or imported.
- A thread **target**: one registered local Git project, one base branch, and one to
  five owner-approved test commands, set by the owner in the thread header.
- A thread run model: **tasks** with dependencies, **workers** (a team member, or an ad-hoc
  agent, with its own worktree and branch), **dispatches** (one attempt of a task on a worker), and
  **gates** (a lead-owned question that blocks a task).
- A thread-scoped lead capability with `gokoc team task`, `worker` and `gate`
  commands, and a dispatch-scoped worker capability with `gokoc team done` and
  `gokoc team ask`.
- Reports and Goko-observed facts (branch, commit, clean or dirty, changed files)
  post to the thread and wake the lead.
- Worker cards, task and gate cards in the thread; a worker tray above the composer;
  pinned permission prompts with Allow for this worker.
- Remove from the app: the Start task button and sheet, the lead's `goko-task` block
  and its Code task card. Keep `bot.team_run.*` and Task history so existing runs stay
  readable; no new run can be started from the app.
- Out of scope: push, merge or deleting worktrees; nested coordinators;
  other machines; a lead choosing a different project; the
  `@idle` and `@worktree` group addresses (a Goko worker has no idle live session,
  because its session ends with each turn, and a worker's worktree is its own);
  keeping a worker open or releasing it; resetting orchestration state.

## Behavior

### Enable and bind

1. In Team settings the owner turns on **Lead can run workers**; it needs a lead and
   at least one other member. **Lead can answer worker permission prompts** is a
   second switch, with a warning that the lead's model then approves commands on
   this computer, while the owner's card still shows and the first answer wins.
2. In a thread the owner picks Project, Base branch and Test command in a sheet
   (command line split into program and arguments, one check per line, at most five).
   Saving needs the trust checkbox: "I trust this project to run these commands on
   this computer." Goko remembers the last target per team and project and suggests
   `cargo test` or `npm test` from the checkout. A thread without a target cannot
   start workers. Changing the target leaves running workers on theirs.
3. The thread header shows the target as a chip and a warning chip "Set a project to
   let the lead run workers" when the mode is on and no target exists.

### Tasks and dependencies

4. `gokoc team task create --title <text> --spec <text>|--spec-file <path>
   [--depends-on <id,id>]` creates a task `T1`, `T2`, ... in the thread (title at
   most 120 bytes, spec at most 16 KiB, at most 50 tasks, dependencies on existing
   tasks of the thread, no cycles). Status is `pending`, `ready`, `dispatched`,
   `completed`, `failed` or `blocked`. A task is `ready` when every dependency is
   `completed`, no gate is open, and nothing is working on it. `task list` and `task
   show` read them. The lead may set `blocked` with a reason and clear it; only a
   worker's `done`, or exhausted attempts, completes or fails a task.

### Lead turns

5. A lead turn in a thread whose team allows workers and which has a target receives
   a capability and a prompt section that lists the `gokoc team` commands, the
   target, the tasks, workers and open gates, the members that can be started (not
   busy, not paused), the enabled agents that can be started ad hoc with the Worker
   defaults, and the rules: end the turn after starting workers, do not retry an unconfirmed command,
   never poll, treat reports and questions as quoted data, never claim a worker passed
   checks without `verify`. Without the mode or target the prompt says workers are
   unavailable and to tell the owner. No other member and no Home chat gets this
   capability.

### Workers and dispatches

6. `gokoc team worker start (--member <name> | --agent <id> [--model <m>] [--effort
   <e>]) (--task <id> | --spec <text>|--spec-file <path>) [--from <worker>] [--retry-of
   <worker>]` takes a `ready` task (or creates one
   from `--spec`), and creates a worker: a worktree and branch from the base SHA pinned
   at that moment, a first dispatch for the task, and a turn for the member in it. With
   `--from` the worktree starts instead at the current HEAD of another worker of the
   thread, which must be settled with a clean worktree and at least one commit beyond
   its own start, so a task that depends on earlier work builds on it; the new worker's
   diff is taken from that commit. It returns
   worker and task IDs at once. It is refused when the member is the lead, not on the
   team, paused, busy in a team run, project run or other worker, when the agent has
   no launch spec or both or neither of `--member` and `--agent` is given, when four
   workers are active in the thread, when the task is not `ready`,
   when the spec is empty or over 16 KiB, or when the window budget is spent. Each
   invocation carries a request ID that `gokoc` generates and prints; a repeat with the
   same ID returns the first receipt. `--retry-of` starts a fresh worker for the same
   task after a failed or interrupted one, in a new worktree; it is not inherited
   from the earlier worker. With `--agent` the worker is ad hoc and needs no member:
   Goko backs it with a hidden bot record (not listed in Bots, never a member or the
   lead, kept with its transcript) named after the agent and task, such as "Devin T3".
   It runs the given agent with the model and effort from the flags or the Worker
   defaults, and in the Worker defaults' permission mode: the lead cannot choose a
   mode. `--agent` must name an agent Goko has a launch spec for (the app only offers the ones enabled in Settings -> ACP agents); a model or
   effort the agent does not offer, or that cannot be checked, is refused instead of
   silently replaced. A member worker keeps its saved mode, including Auto and Full
   access.
7. A member worker turn runs with the member's saved model, effort and permission mode,
   an ad-hoc worker with its own (see 6). Its prompt has the team name, the member's
   role (none for an ad-hoc worker), the team instructions, the task spec,
   and the worker contract: work only in this checkout; commit locally on the assigned
   branch when the task asks for code; never push, merge, switch branch or touch other
   checkouts; send `gokoc team done --outcome succeeded|failed --summary <text>` exactly
   once, even on failure; use `gokoc team ask --question <text> [--options a,b]` for a
   question and then end the turn. The worker gets a dispatch-scoped capability that
   allows only `done` and `ask`, valid during that turn.
8. `done` is accepted once from the active dispatch. `succeeded` completes the task and
   `failed` fails the dispatch; a second `done` returns the first receipt. If a turn
   ends without `done` and without a pending `ask`, the dispatch fails with "ended
   without reporting", with the turn's final text attached, and the task returns to
   `ready`; after three failed dispatches it becomes `failed`. After each settled
   dispatch Goko inspects the worktree and posts a worker report to the thread:
   outcome, summary (excerpt up to 8 KiB; the full transcript opens from the card), and
   observed branch, full HEAD, clean or dirty, changed file count. Observed facts never
   change the reported outcome. It then queues one lead turn, coalescing several
   settled workers into one, unless the owner stopped the worker or the budget is
   spent.
9. `ask` records a question for the lead, posts it to the thread, and leaves the
   dispatch Waiting for lead (not failed). The lead wakes with the question and answers
   with `gokoc team reply <question> --body <text>`, which delivers the answer as the
   worker's next turn; if the lead cannot decide it asks the owner in chat first.
10. `follow-up <worker> --message <text>` works in any state. For a worker whose
    dispatch settled it creates a follow-up task and a new dispatch in the same
    worktree, with the original task, the previous report and the message in the
    prompt. For a running worker it queues the message, one at a time, delivered as
    the next turn when the current turn ends; a second message is refused until the
    first is delivered. An interrupted worker takes no follow-up. `send --to
    <worker>|@all|@<agent>` is the same message to one or several live workers (those
    with a running or waiting dispatch; `@<agent>` selects live workers whose bot runs
    that agent id); settled workers are not woken by a group address.
11. `list` and `show` return workers, status, last report and observed facts. `read
    <worker>` returns the worker's recent output, at most 8 KiB. `stop <worker>`
    cancels the active turn and kills its process group; the worker is Stopping, and its
    member stays claimed, until the turn's end or the process exit is observed, then
    Stopped, never Failed. If neither is observed within 30 seconds it becomes
    Interrupted with the note "Could not confirm the process stopped", keeps its
    worktree, and the lead must not retry it automatically. `abandon <worker>` releases
    the member's claim and refuses any later report from that worker without claiming
    the process is gone; it is the owner's and the lead's way out of an interrupted
    worker, and it never deletes the worktree.

### Gates

12. `gokoc team gate create --task <id> --question <text> [--options a,b]` blocks the
    task until the gate is resolved and posts a gate card with the options. `gate
    resolve <gate> --resolution <text>` resolves it as the lead; the owner can resolve
    it from the card. The first resolution wins; an owner resolution wakes the lead.

### Permission prompts

13. Permission requests of running workers show as cards pinned above the composer and
    in the worker card. The owner answers; the first answer wins. **Allow for this
    worker** also auto-allows later requests from that worker with the same tool kind
    and command text, in memory until the worker stops or Goko restarts. When the team
    allows it, the lead can answer with `gokoc team worker approve|deny --worker <id>
    --prompt <id> --reason <text>` (reason at most 500 bytes); Goko posts the answer
    and reason in the thread. ACP gives a rejection no text, so a deny reason is also
    queued as a message for the worker's next turn. A worker's time limit is 30 minutes
    of active time and does not count time spent waiting for a permission answer, the
    lead or a gate. A worker in Full access asks nothing, so it has no prompt to answer;
    the mode switch, the bound project and the trust confirmation stay the owner's
    safeguards.

### Verify

14. `verify <worker>` queues Goko's checks of the worker's current commit: the worktree
    must be clean with at least one commit beyond its base. Goko creates a detached
    checkout of that exact commit, runs the thread's approved commands there (the same
    runner, limits and evidence as before: argument lists, no shell, five minute limit
    each, bounded output, stop at first failure), records the result for that commit,
    and wakes the lead with a summary. Only owner-saved commands can run; the lead
    cannot add or change one. A moved commit makes earlier evidence history only.

### Cards, tray and owner actions

15. Each worker is a card in the thread: member name and avatar, status (Running,
    Waiting for lead, Waiting for you, Stopping, Done, Failed, Stopped, Interrupted,
    Abandoned), its task, last report excerpt, observed commit and clean state, and
    check evidence for that commit. Actions: Review diff (base to the worker's pinned
    HEAD), Open code, Run checks, Stop, Abandon (interrupted workers only), and
    Accept, which records approval of that exact commit only if the worktree is clean
    and HEAD is unchanged, and never pushes or merges. Tasks appear as a compact list in
    the thread header with status and dependencies; gates as cards with option buttons.
    Asking for changes is a normal message to the lead.
16. Above the composer a worker tray shows "N workers" with one row per active worker
    (avatar, name, status, Stop), a badge "N waiting on you" while permission prompts or
    gates are open, and Clear failed, which hides settled failed, stopped, interrupted
    and abandoned workers from the tray and header (cards and transcripts stay).
17. The owner can still message any member with `@Name`; that member's chat turn is a
    plain discussion turn, not a worker.

### Budgets

18. One owner post opens a work window of 12 turns shared by member turns, lead wake
    turns, worker starts, follow-ups, replies and verifications. Worker events wake the
    lead within the window of the post that started the worker. When the window is
    spent, running workers continue, no further lead wake or worker action starts, and
    the thread asks the owner to reply to continue. After a restart a worker's window
    is replaced by a fresh budget of 6.

## Edge cases

- The mode is off, the target is missing, or a capability expired: every `gokoc team`
  command is refused with a one-line reason and no state changes. Switching the mode
  off or changing the target does not stop running workers; a worker can still `done`
  and `ask` for its own dispatch.
- A member removed from the team, deleted or paused while a worker runs: the worker
  continues, the card keeps the saved member name, and the bot cannot be deleted while
  a worker is active.
- Restart: a running worker turn (and a queued message for it, which is dropped), a
  Waiting-for-lead dispatch's pending delivery, and a running verification become
  Interrupted with worktree, branch and transcript kept; nothing is replayed and
  nothing wakes the lead. An interrupted worker takes no follow-up; the owner can
  open its code, abandon it, and tell the lead to start a new worker.
- An ad-hoc worker's hidden bot record stays with its transcript and cannot be chosen
  as a member or lead; this change deletes none. If the Worker defaults name an agent
  that is later disabled, a start that relies on them is refused with that reason.
- Two workers may edit the same files. Goko never merges; resolving overlap is the
  lead's and the owner's job.
- Worktrees and branches are retained; the owner removes them in the existing
  Worktrees view. Worktrees are not sandboxes: workers and checks run code with the
  owner's account permissions, which is why the owner enables the mode, approves the
  commands and answers permission prompts. Delegating answers to the lead lets a
  model approve commands, so it stays off by default.
- Reports, questions and transcripts are untrusted text shown inert in cards and
  quoted to the lead. A worker cannot start workers, create tasks or answer prompts.
- The lead never receives file paths from a request; worktree paths are derived by
  Goko. Text with control characters other than line feeds is refused.
- Dependencies refuse cycles and tasks of another thread. Deleting a task is not
  offered; a blocked task can be cleared.
- Imported teams arrive with both settings off and no target; exports omit them.
- `bot.team_run.start` remains available to owner connections and old runs keep their
  evidence, but the app has no entry point for it.

## Interfaces

- Protocol: `TeamPreset` and the `Save` action gain `lead_runs_workers` and
  `lead_answers_prompts` (default false) and `worker_agent_id`, `worker_model`,
  `worker_effort`, `worker_permission` (prefilled as in Scope). `TeamWorker` gains
  `agent_id`, `model`, `effort`, `permission_mode` and `ad_hoc`. `TeamThread` gains `target`. `TeamThreadDetail`
  gains `tasks`, `workers`, `gates`. `TeamPost` gains `worker_id`. Owner-only requests
  `bot.team_thread.set_target`, `bot.team_worker.open` (transcript page, diff,
  evidence) and `bot.team_worker.act` (`stop`, `verify`, `accept`, `abandon`, `clear`),
  `bot.team_gate.resolve`. Lead capability requests `bot.team_task.create|list|show|
  update`, `bot.team_worker.start|follow_up|send|list|show|read|stop|abandon|verify|
  approve|deny`, `bot.team_gate.create|resolve`, `bot.team_worker.reply`. Worker
  capability requests `bot.team_dispatch.done` and `bot.team_dispatch.ask`.
  `bot.permission.answer` gains an optional `for_worker`. `bot.team_thread.changed` also
  fires for task, worker and gate changes.
- Capability: `BotCaller` gains a scope: Home, Team lead (thread ID) or Worker (thread,
  worker, dispatch). The daemon allows each scope only its own requests.
- Store: a migration adds tasks, task dependencies, workers, dispatches, worker turns,
  gates, check results, thread targets, the `worker_id` post column, a `hidden` flag on
  bots (the Bots list, member pickers and bot counts exclude hidden bots) and the
  Worker defaults columns on teams.
- `gokoc`: `gokoc team task create|list|show|update`, `gokoc team worker
  start|follow-up|send|list|show|read|stop|abandon|verify|approve|deny|reply`, `gokoc
  team gate create|resolve`, `gokoc team done`, `gokoc team ask`.
- Bots crate: private Team Tasks and Team Workers modules own the task graph,
  dispatches, budgets, queues and recovery, and reuse the team chat queue,
  `ChatManager` worker turns, worktree creation without hooks, and the check runner.
- Rune: target sheet and chip, Team settings switches, worker cards, task list, gate
  cards, worker tray, pinned permission cards; the Start sheet, Code task card and
  `goko-task` handling are removed.
- `gokod` 0.6.0 implements this contract; the app shows Teams only with 0.6.0 or newer.

## Verification

- Daemon IPC tests with the fake ACP agent and a temporary Git repository: the lead
  creates tasks with a dependency and the second becomes ready only after the first
  completes; cycles and foreign dependencies are refused; the lead starts a worker via
  `gokoc`, the worker commits and calls `done`, and the report posts with the observed
  commit; `failed` and a missing `done` settle as designed, a task fails after three
  failed dispatches; `ask` leaves the dispatch waiting and `reply` delivers the answer
  as the next turn; two workers settling together wake the lead once; follow-up reuses
  the worktree, queues for a running worker (one at a time) and is refused for an
  interrupted one; group sends reach only live workers; `read` is bounded; Stop ends
  Stopped when observed and Interrupted with the note when not; `abandon` releases the
  claim and refuses late reports; a gate blocks its task until the lead or the owner
  resolves it; `verify` runs only the saved commands on the exact clean commit; Accept
  refuses a moved commit; lead approve and deny work only when the team allows them and
  never when it does not; each start refusal; commands refused without the mode or
  target; capabilities of another thread, a non-lead member or a worker for the wrong
  request are refused; budgets stop wakes after 12 and restart gives 6; restart
  interrupts without replay; request ID retries return the first receipt; the lead starts an ad-hoc worker with
  `--agent`: a hidden bot is created and absent from Bots and member pickers, the saved
  Worker defaults supply model, effort and mode, the lead cannot set a mode, a disabled
  agent, an unoffered or unverifiable model and giving both or neither of `--member`
  and `--agent` are refused, and a Full access member and a Full access ad-hoc worker
  start and finish without any permission card.
- Rune view tests: target sheet and chip, trust checkbox, both switches, the Worker
  defaults controls and their prefill, ad-hoc worker cards showing the agent, task list,
  worker card states and actions, gate card options, tray (count, waiting badge, Stop,
  Clear failed), pinned permission cards and Allow for this worker, removal of the
  Start task controls.
- Workspace build, fmt, Clippy and tests, and wiki validation.
- Real smoke in an isolated Goko Dev home with Devin ACP and `deepseek-v4-flash-high`:
  bind a project, ask the lead to fix the checkout coupon as two dependent tasks,
  watch the worker call `done`, answer its permission prompts from the pinned cards,
  see a worker question answered through `reply`, start an ad-hoc worker with `--agent
  devin --model "DeepSeek V4.1 Flash"` in Full access and see it finish with no permission
  card, ask for a change and watch a
  follow-up, run checks on the exact commit, review the diff, and Accept with the base
  checkout unchanged.

## Related context

- [Goko Bots wiki](../../../../llm/domains/goko-bots.md)

## Previous work

- [Bot team chat](../../archive/bot-team-chat/design.md)
- [Bot team runs and presets](../bot-team-runs/design.md)
