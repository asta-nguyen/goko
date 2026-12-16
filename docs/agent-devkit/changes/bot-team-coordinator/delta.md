# Delta

Merged into docs/llm/: 2026-11-29

## MODIFIED Requirements

### BOT-team-chat

Previously: started a PM, Dev and QA run from an explicit Start action in the thread.

Baseline:

````md
### BOT-team-chat

The system SHALL let the owner create teams with any number of member bots, a lead, Dev and QA roles and team instructions, chat with a team in threads where an unaddressed post wakes only the lead and `@Name` or `@all` wakes the named members within a bounded number of member turns, and start the team's PM, Dev and QA run only from an explicit Start action in a thread that then shows the run's questions, progress and review in that thread.

#### Scenario: The owner asks the team something

- GIVEN a team of four bots whose lead is PM
- WHEN the owner posts a message without a mention
- THEN only the lead replies in the thread, and a reply that mentions `@QA` wakes QA for one turn

#### Scenario: Members keep mentioning each other

- GIVEN member replies keep mentioning other members
- WHEN twelve member turns have run for one owner post
- THEN no further member turn starts and the thread asks the owner to reply to continue

#### Scenario: The owner starts code work

- GIVEN a team with Dev and QA assigned and a confirmed test command for the project
- WHEN the owner presses Start on the thread's task card
- THEN a team run starts for that thread, a PM question is answered from the thread composer, and the thread shows the review card for the verified commit

#### Scenario: Chat alone never touches a repository

- GIVEN the owner and members discuss a code change in a thread
- WHEN no one presses Start
- THEN no worktree, check process or team run is created

Evidence: `crates/bots/src/team_chat.rs`, `crates/bots/src/team_presets.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `apps/rune/src/bots/team_chat.rs`
````

Replacement:

````md
### BOT-team-chat

The system SHALL let the owner create teams with any number of member bots, a lead, Dev and QA roles, team instructions and two settings, Lead can run workers and Lead can answer worker permission prompts, both off by default, and Worker defaults (agent, model, effort and permission mode, prefilled with Full access), chat with a team in threads where an unaddressed post wakes only the lead and `@Name` or `@all` wakes the named members within a bounded number of member turns, and bind a thread to one registered project, base branch and owner-approved test commands, with the lead able to run workers only when the first setting is on and the thread is bound.

#### Scenario: The owner asks the team something

- GIVEN a team of four bots whose lead is PM
- WHEN the owner posts a message without a mention
- THEN only the lead replies in the thread, and a reply that mentions `@QA` wakes QA for one turn

#### Scenario: Members keep mentioning each other

- GIVEN member replies keep mentioning other members
- WHEN twelve member turns have run for one owner post
- THEN no further member turn starts and the thread asks the owner to reply to continue

#### Scenario: The lead cannot run workers yet

- GIVEN a team whose Lead can run workers setting is off, or a thread with no bound project
- WHEN the lead replies to a request for a code change
- THEN the lead has no capability, and no worktree, worker or check process is created

#### Scenario: The owner binds a thread

- GIVEN the setting is on and the owner saves a project, base branch and test command with the trust confirmation
- WHEN the lead takes its next turn in that thread
- THEN it receives a capability limited to that thread and a list of its tasks, workers and the members it can start

Evidence: `crates/bots/src/team_chat.rs`, `crates/bots/src/team_presets.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `apps/rune/src/bots/team_chat.rs`
````

### BOT-capability

Previously: allowed only the Home chat requests and issued the capability only for a Home chat agent process.

Baseline:

````md
### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's Home chat agent process starts, keep it in memory keyed to the bot, the chat, and the current turn, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, and allow it only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, resolving an empty `bot_id` from the capability and refusing another bot's id.

#### Scenario: A bot capability asks for items

- GIVEN a live capability for bot A
- WHEN `gokoc bot item list` sends `bot.item.list` with an empty `bot_id`
- THEN the daemon resolves bot A and returns its items

#### Scenario: A bot capability sends a request

- GIVEN a live capability for bot A's running turn
- WHEN `gokoc bot send --to B --type question --text "Ready?"` sends `bot.request.send`
- THEN the daemon records bot A as the sender and returns a receipt

#### Scenario: An owner connection asks for a bot request

- GIVEN an owner connection with the daemon token
- WHEN it sends `bot.request.send`
- THEN the daemon refuses with `invalid_argument`

#### Scenario: A revoked capability

- GIVEN a capability whose turn has ended and grace has passed
- WHEN it opens a connection
- THEN the handshake fails with `auth_failed`

#### Scenario: A later turn of the same session

- GIVEN a bot whose first turn ended more than 60 seconds ago and whose agent session is still open
- WHEN the owner sends another message and the agent runs `gokoc bot status` with the token from its environment
- THEN the daemon accepts it and reports the new turn id

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`
````

Replacement:

````md
### BOT-capability

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's Home chat agent process starts, for a team lead's thread turn when its team lets the lead run workers, and for a worker's turn, keep it in memory keyed to the bot, the chat, the current turn and, for a lead or a worker, the thread and, for a worker, its dispatch, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, and allow a Home chat capability only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, a team lead capability only `bot.cli.status` and the lead's `bot.team_task.create`, `bot.team_task.list`, `bot.team_task.show`, `bot.team_task.update`, `bot.team_worker.start`, `bot.team_worker.follow_up`, `bot.team_worker.send`, `bot.team_worker.list`, `bot.team_worker.show`, `bot.team_worker.read`, `bot.team_worker.stop`, `bot.team_worker.abandon`, `bot.team_worker.reply`, `bot.team_worker.verify`, `bot.team_worker.approve`, `bot.team_worker.deny`, `bot.team_gate.create` and `bot.team_gate.resolve` requests for its own thread, and a worker capability only `bot.team_dispatch.done` and `bot.team_dispatch.ask` for its own dispatch, resolving an empty `bot_id` from the capability and refusing another bot's id.

#### Scenario: A bot capability asks for items

- GIVEN a live capability for bot A
- WHEN `gokoc bot item list` sends `bot.item.list` with an empty `bot_id`
- THEN the daemon resolves bot A and returns its items

#### Scenario: A bot capability sends a request

- GIVEN a live capability for bot A's running turn
- WHEN `gokoc bot send --to B --type question --text "Ready?"` sends `bot.request.send`
- THEN the daemon records bot A as the sender and returns a receipt

#### Scenario: An owner connection asks for a bot request

- GIVEN an owner connection with the daemon token
- WHEN it sends `bot.request.send`
- THEN the daemon refuses with `invalid_argument`

#### Scenario: A revoked capability

- GIVEN a capability whose turn has ended and grace has passed
- WHEN it opens a connection
- THEN the handshake fails with `auth_failed`

#### Scenario: A later turn of the same session

- GIVEN a bot whose first turn ended more than 60 seconds ago and whose agent session is still open
- WHEN the owner sends another message and the agent runs `gokoc bot status` with the token from its environment
- THEN the daemon accepts it and reports the new turn id

#### Scenario: A team lead capability asks for something else

- GIVEN a live capability for a team lead's turn in thread T
- WHEN `gokoc` sends `bot.request.send`, `bot.item.add`, or a worker request for another thread
- THEN the daemon refuses the request

#### Scenario: A worker capability asks for something else

- GIVEN a live capability for a worker's turn
- WHEN `gokoc` sends anything but `bot.team_dispatch.done` or `bot.team_dispatch.ask` for its own dispatch
- THEN the daemon refuses the request

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`
````

## ADDED Requirements

### BOT-team-workers

Page: `docs/llm/domains/goko-bots.md`
Search: checked every requirement with prefix BOT in `docs/llm/domains/goko-bots.md`; none covers a lead starting worker bots in worktrees from a team thread.

Requirement:

````md
### BOT-team-workers

The system SHALL let a team lead whose thread is enabled and bound start workers, either team member bots or ad-hoc workers of an agent with a launch spec that need no bot created first, in separate worktrees and branches of the bound project, report each worker's own outcome with Goko-observed commit state in the thread, wake the lead, steer a worker with follow-up messages including a queued message for a running worker, mark a worker stopped only when its stop is observed, run only the owner-approved test commands against a worker's exact clean commit, ask the owner for every worker permission prompt unless the owner lets the lead answer, and record owner acceptance only for an unchanged clean commit, without pushing, merging or replaying uncertain work.

#### Scenario: The lead starts a worker

- GIVEN an enabled team, a bound thread, a ready task and an idle member
- WHEN the lead runs `gokoc team worker start --member Dev --task T1`
- THEN Goko returns worker and task IDs at once, creates a worktree and branch from the pinned base commit, runs Dev there, and posts Dev's report with the observed commit and wakes the lead when Dev reports

#### Scenario: A worker cannot be started

- GIVEN the member is the lead, busy or paused, the agent has no launch spec or does not offer the model, both or neither of member and agent are named, the task is not ready, or four workers are already active
- WHEN the lead tries to start it
- THEN Goko refuses with a reason and creates no worktree

#### Scenario: The lead starts an ad-hoc worker

- GIVEN an enabled team, a bound thread, a ready task and Worker defaults that name an agent with a launch spec
- WHEN the lead runs `gokoc team worker start --agent devin --task T1` and does not name a permission mode
- THEN Goko starts the worker with the default model, effort and permission mode without creating a bot the owner sees, a Full access worker asks no permission, and the lead cannot raise or lower the mode

#### Scenario: The lead steers a running worker

- GIVEN a worker whose turn is running
- WHEN the lead sends a follow-up message
- THEN Goko queues it and delivers it as the next turn when the current turn ends, refuses a second message until then, and refuses any follow-up for an interrupted worker

#### Scenario: A stop cannot be confirmed

- GIVEN the owner or the lead stops a running worker
- WHEN neither the end of its turn nor the exit of its process is observed within thirty seconds
- THEN the worker is Interrupted with a note that the stop could not be confirmed, its worktree is kept, and it is not reported as Failed or retried automatically

#### Scenario: Checks run on the exact commit

- GIVEN a worker with a clean worktree and a commit beyond its base
- WHEN the lead or the owner asks for verification
- THEN Goko runs only the saved commands in a detached checkout of that commit, records the result for that commit, and refuses a dirty or uncommitted worker

#### Scenario: A worker asks permission

- GIVEN a running worker whose agent asks to run a command
- WHEN the request arrives
- THEN the owner sees an Allow and Deny card in the thread, the lead can answer only when the owner enabled that setting and the first answer wins, and waiting does not count toward the worker's time limit

#### Scenario: The daemon restarts during a worker turn

- GIVEN a worker turn was running without a saved report
- WHEN the daemon restarts
- THEN the worker is interrupted, its worktree and transcript remain, and Goko does not rerun the turn or wake the lead

#### Scenario: The commit moves before acceptance

- GIVEN the owner reviewed a worker's commit
- WHEN the worker's HEAD changes or its worktree becomes dirty before the owner accepts
- THEN Goko refuses the acceptance for the earlier commit

Evidence: `crates/bots/src/team_workers.rs`, `crates/bots/src/team_checks.rs`, `crates/cli/src/commands.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/team_chat.rs`
````

### BOT-team-tasks

Page: `docs/llm/domains/goko-bots.md`
Search: checked every requirement with prefix BOT in `docs/llm/domains/goko-bots.md`; none covers task dependencies, worker reports, questions or gates in a team thread.

Requirement:

````md
### BOT-team-tasks

The system SHALL let the lead of an enabled and bound thread keep tasks with dependencies that become ready only when every dependency is completed and no gate is open, complete a task only from the single done report of the worker dispatched on it, fail a dispatch that ends without a report and fail the task after three failed dispatches, relay a worker's question to the lead and its answer back as the worker's next turn, and let the lead or the owner resolve a gate that blocks a task.

#### Scenario: A dependent task waits

- GIVEN task T2 depends on task T1
- WHEN T1 is not yet completed
- THEN T2 is pending and cannot be dispatched, and it becomes ready once T1 completes

#### Scenario: A worker reports

- GIVEN a worker dispatched on a task
- WHEN it sends done with outcome succeeded
- THEN the task is completed, a repeated done returns the first receipt, and Goko's observed commit state never changes the outcome

#### Scenario: A worker ends without a report

- GIVEN a worker turn ends with no done report and no pending question
- WHEN Goko settles the dispatch
- THEN the dispatch fails as ended without reporting, the task returns to ready, and after three failed dispatches the task fails

#### Scenario: A worker asks the lead

- GIVEN a worker sends a question and ends its turn
- WHEN the lead replies
- THEN the dispatch stays waiting until the reply, and the reply is delivered as the worker's next turn

#### Scenario: A gate blocks a task

- GIVEN the lead creates a gate on a task
- WHEN the lead or the owner resolves it
- THEN the task stays blocked until the first resolution, and an owner resolution wakes the lead

Evidence: `crates/bots/src/team_tasks.rs`, `crates/bots/src/team_workers.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`, `apps/rune/src/bots/team_chat.rs`
````
