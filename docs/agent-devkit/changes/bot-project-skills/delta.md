# Delta

Merged into docs/llm/: 2026-11-30

## MODIFIED Requirements

### BOT-project-skills

Previously: personal bot links supplied both Home and Team Chat; there was no thread-level selection.

Baseline:

````md
### BOT-project-skills

The system SHALL let the owner link and preview registered local projects as skill sources for an individual bot, supply the current skill index to its chat turns without changing their working directory or permissions, and scope a code worker's skill index to its assigned checkout.

#### Scenario: The owner links a project

- GIVEN an existing bot and a registered local project containing valid skills
- WHEN the owner links it in the bot's Skills settings
- THEN the bot can use those skills in Home and Team Chat while still running in its own home, and the link does not launch a worker or grant a capability

#### Scenario: The owner unlinks a skill source

- GIVEN a live chat that was offered skills from a linked project
- WHEN the owner unlinks the project
- THEN the next turn receives the current selection without the removed source, while the existing chat history remains

#### Scenario: A lead names a skill for code work

- GIVEN a lead using a skill from a linked project and a worker assigned to a checkout of that project
- WHEN the worker receives a work brief naming the skill
- THEN its skill index comes only from the assigned checkout, and the worker is told to report the skill missing rather than use a copy from another checkout

Evidence: `crates/bots/src/project_skills.rs`, `crates/bots/src/chat.rs`, `crates/daemon/tests/bot_skill_projects_ipc.rs`, `apps/rune/src/bots/project_skills.rs`, `apps/rune/src/view_tests.rs`
````

Replacement:

````md
### BOT-project-skills

The system SHALL let the owner preview and link registered projects for Home Chat, default Team Chat to the skills of its own fixed project with a per-thread opt-out, and supply code workers with skills only from their assigned checkouts, without granting permissions through skill settings.

#### Scenario: A bot has a personal link

- GIVEN a bot whose owner linked a project in its Skills settings
- WHEN the bot runs in Home Chat or answers in a General Team Chat thread
- THEN the personal skills are available in Home Chat only, and neither turn changes its working directory or gains a capability from the link

#### Scenario: A team starts a thread from a project

- GIVEN Project A is available in the active editor workspace and the team can be reused across projects
- WHEN the owner starts a draft and sends the first message with Project A displayed and skills enabled
- THEN the thread is pinned to A and the first lead turn and later member turns receive only A's project skills without configuring each bot or authorizing code

#### Scenario: The editor moves to another project

- GIVEN the owner is chatting in a thread pinned to Project A
- WHEN the editor moves to Project B and the owner starts a separate thread for B
- THEN the original thread keeps A's identity and history, the new thread gets B's skills only, and a linked code task or target for B cannot be set on the original thread

#### Scenario: Project skills are disabled or the source goes away

- GIVEN a project thread was offered project skills
- WHEN the owner turns skills off or the project becomes unavailable
- THEN new turns no longer receive that skill source or fall back to another project, and the thread keeps its identity and chat history

#### Scenario: A lead names a skill for code work

- GIVEN a lead using a thread skill and a worker assigned to a checkout
- WHEN the worker receives a brief naming the skill
- THEN its skill index comes only from the assigned checkout, and the worker is told to report the skill missing rather than use a copy from another checkout

Evidence: `crates/bots/src/project_skills.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/team_chat.rs`, `crates/bots/src/team_runs.rs`, `crates/daemon/tests/bot_skill_projects_ipc.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`, `apps/rune/src/bots/project_skills.rs`, `apps/rune/src/bots/team_chat.rs`, `apps/rune/src/bots/team_thread_project.rs`, `apps/rune/src/view_tests.rs`
````
