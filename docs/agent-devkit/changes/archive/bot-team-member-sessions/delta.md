# Delta

Merged into docs/llm/: 2026-11-26

## ADDED Requirements

### BOT-team-sessions

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT; `BOT-team-chat` covers thread routing, the turn budget and Stop, `BOT-chat` covers Home chat sessions, and no requirement covers a team member's saved session or what a member turn sends.

Requirement:

````md
### BOT-team-sessions

The system SHALL give each team member one chat per thread whose saved agent session is loaded again on the member's next turn when the agent supports it, send a resumed turn only the thread posts after that member's last completed reply in that chat (never the member's own posts, newest kept under 24,000 bytes), send the team context and project skill index only when they changed, after a daemon restart or after eight resumed turns, send the team context and the full history window when the session is new, and start a new session instead of resuming when the chat's last reported context use is at least 75% or setup timed out, while a code run's PM, Dev and QA stages keep one fresh session per turn.

#### Scenario: A member's second turn

- GIVEN a member answered once in a thread and two posts followed
- WHEN the member is woken again
- THEN its prompt holds only those two posts and not its own reply or the team context

#### Scenario: Team instructions change

- GIVEN a member with a resumed session
- WHEN the owner edits the team instructions and wakes the member
- THEN the next prompt holds the new team context once and the turn after it does not

#### Scenario: The session cannot be resumed

- GIVEN a member whose agent cannot load its saved session
- WHEN the member is woken
- THEN a new session starts with the team context and the full history window

#### Scenario: Two threads

- GIVEN the same bot is a member in two threads
- WHEN each thread wakes it
- THEN each thread uses its own chat and sees only its own posts and project skills

#### Scenario: A code run stage

- GIVEN a thread with a started code run
- WHEN its Dev stage runs
- THEN the stage starts a fresh session as before

Evidence: `crates/bots/src/team_chat.rs`, `crates/bots/src/chat.rs`, `crates/bots/src/schema.rs`, `crates/bots/src/store.rs`, `crates/daemon/tests/bot_team_chat_ipc.rs`
````
