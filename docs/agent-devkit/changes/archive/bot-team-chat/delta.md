# Delta

Merged into docs/llm/: 2026-11-25

## ADDED Requirements

### BOT-team-chat

Page: `docs/llm/domains/goko-bots.md`
Search: checked every requirement with prefix BOT in `docs/llm/domains/goko-bots.md`; none covers chatting with a team or starting a team run from a thread.

Requirement:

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
