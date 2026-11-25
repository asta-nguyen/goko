# Delta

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

The system SHALL let the owner create teams with any number of member bots, a lead, Dev and QA roles, team instructions and a Lead can run workers setting that is off by default, chat with a team in threads where an unaddressed post wakes only the lead and `@Name` or `@all` wakes the named members within a bounded number of member turns, and bind a thread to one registered project, base branch and owner-approved test commands, with the lead able to run workers only when the setting is on and the thread is bound.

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
- THEN it receives a capability limited to that thread and a list of the workers it can start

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

The system SHALL authenticate `gokoc` with a 64-hex-character capability in `Hello`, never the daemon token, issue it when a bot's Home chat agent process starts or for a team lead's thread turn when its team lets the lead run workers, keep it in memory keyed to the bot, the chat, the current turn and, for a lead, the thread, re-arm it with the new turn id at each turn of that session, refuse it once 60 seconds have passed after a turn ends until the next turn, forget it when the session closes, and allow a Home chat capability only `bot.cli.status`, `bot.cli.list`, `bot.item.list`, `bot.item.get`, `bot.item.add`, `bot.item.set`, `bot.item.comment`, `bot.memory.list`, `bot.memory.forget`, and `bot.request.send`, and a team lead capability only `bot.cli.status` and the `bot.team_worker.start`, `bot.team_worker.follow_up`, `bot.team_worker.list`, `bot.team_worker.show`, `bot.team_worker.read`, `bot.team_worker.stop` and `bot.team_worker.verify` requests for its own thread, resolving an empty `bot_id` from the capability and refusing another bot's id.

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

Evidence: `crates/bots/src/capability.rs`, `crates/bots/src/chat.rs`, `crates/daemon/src/auth.rs`, `crates/daemon/src/server.rs`, `crates/daemon/tests/bots_ipc.rs`, `crates/daemon/tests/bot_team_workers_ipc.rs`
````

## ADDED Requirements

### BOT-team-workers

Page: `docs/llm/domains/goko-bots.md`
Search: checked every requirement with prefix BOT in `docs/llm/domains/goko-bots.md`; none covers a lead starting worker bots in worktrees from a team thread.

Requirement:

````md
### BOT-team-workers

The system SHALL let a team lead whose thread is enabled and bound start team member bots as workers in separate worktrees and branches of the bound project, report their outcome and Goko-observed commit state in the thread, wake the lead, continue a worker on request including a queued message for a running worker, mark a worker stopped only when its stop is observed, run only the owner-approved test commands against a worker's exact clean commit, ask the owner for every worker permission prompt, and record owner acceptance only for an unchanged clean commit, without pushing, merging or replaying uncertain work.

#### Scenario: The lead starts a worker

- GIVEN an enabled team, a bound thread and an idle member
- WHEN the lead runs `gokoc team worker start --member Dev --brief ...`
- THEN Goko returns a worker ID at once, creates a worktree and branch from the pinned base commit, runs Dev there, posts Dev's report with the observed commit and wakes the lead

#### Scenario: A worker cannot be started

- GIVEN the member is the lead, busy, paused, set to Auto or Full access, or four workers are already active
- WHEN the lead tries to start it
- THEN Goko refuses with a reason and creates no worktree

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
- THEN the owner sees an Allow and Deny card in the thread, the lead cannot answer it, and waiting does not count toward the worker's time limit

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
