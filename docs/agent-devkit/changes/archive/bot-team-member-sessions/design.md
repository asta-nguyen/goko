# Bot team member sessions

## Goal

Make Team Chat member turns cheaper in tokens by following the coordination
reference: a member keeps one conversation per thread, and each turn sends only
what that member has not yet seen. Today every turn creates a new chat, starts a
new agent session and sends the whole history window again.

The saving is **not measured yet**. The evidence is a prompt-size test for the
mechanism and, for real agents, the thread Debug page before and after.

## Scope

- Member chat turns in a thread (`TeamDirectory::Thread`) get one persistent
  chat per (thread, member), resume the member's saved agent session when the
  agent supports it, and send only unseen posts on a resumed turn.
- The team context (team, role, lead, roster, team instructions, reply rules and
  the thread's project skill index) is sent again only when it changed, after a
  daemon restart, or periodically.
- The full history window cap drops from 32 KiB to 24,000 bytes.
- The Debug page labels its count "CHATS", not "TURNS".
- Out of scope: the PM, Dev and QA stages of a code run and project workers
  (they stay one-turn fresh sessions); Home chat; keeping an agent process alive
  between turns (the process still exits after each turn; resume is
  `session/load`); a per-post size cap; mailbox-style message pointers; any
  protocol, IPC or daemon version change (the app does not gate on this).
- Team turns still get no bot capability. The Coordinator change adds a lead
  capability later; because the process restarts every turn, it can carry a fresh
  capability each turn.
- Depends on `bot-project-skills` (thread project and skill index) and
  `bot-thread-debug` (saved chat usage). Their code is uncommitted in the same
  files, so start after it is committed. `bot-team-coordinator` should be
  re-baselined onto this change. It owns `BOT-team-chat`, so this change adds the
  new requirement `BOT-team-sessions` and does not edit `BOT-team-chat`.

## Behavior

1. **Member chat.** A member's first turn in a thread creates a worker chat and
   records (thread, member) to that chat. Later turns reuse it. Another thread
   or another member gets a different chat. Existing threads are not backfilled;
   their per-turn chats stay readable from their posts.
2. **Session.** After a turn the agent process exits, but the chat keeps its saved
   agent session id. The next turn starts the agent and loads that session when
   the agent supports `session/load`, using the path Home chat already uses. If
   loading is unsupported or fails, a new session starts.
3. **What a turn sends.**
   - *New session* (first turn, resume unsupported or failed, or the context
     ceiling below): the team context and the full window (the newest posts, at
     most 40 and 24,000 bytes, with the omitted marker as today).
   - *Resumed session, context unchanged*: only the posts after the member's last
     completed reply in this chat, excluding the member's own posts, newest kept
     within 24,000 bytes, with a marker when older ones were omitted. If the
     member has no completed reply in this chat, send the full window.
   - *Resumed session, context changed, unknown, or refreshed*: the team context
     again, worded as replacing the earlier one, plus the unseen posts.
4. **Given tracking.** The daemon remembers in memory, per chat, a fingerprint of
   the team context plus skill index it last sent in a turn that completed, and
   how many resumed turns have passed. Failed, stopped or interrupted turns do
   not update it. After a daemon restart the entry is gone, so the next resumed
   turn sends the context once. The context is also sent again after 8 resumed
   turns so a provider that compacts old messages does not leave the member
   without its roster or rules.
5. **Context ceiling.** Before resuming, if the chat's last reported usage is at
   least 75% of its context size, drop the saved session id and start a new
   session on the same chat with the full window. With no usage on record, resume.
6. **Unchanged.** One member turn per thread at a time, the 12-turn budget, Stop,
   restart marking running posts interrupted without replay, no bot capability,
   the member's saved permission mode, model and effort applied every turn, the
   thread-pinned project and its skill opt-out, the 15-minute turn limit and the
   90-second agent setup limit.
7. **Transcripts and Debug.** A post's chat is now the member's session for that
   thread, so opening its transcript shows the session so far. Debug counts each
   chat once (it already does) and labels the count "CHATS".

## Edge cases

- **Resume unsupported or failed:** new session and full window, with no error
  shown.
- **Setup times out while resuming:** clear the saved session id so the next turn
  starts a new session instead of repeating the timeout.
- **Stop, error or interrupted turn:** no completed reply is recorded, so the next
  turn sends those posts again, and the given tracking is not advanced.
- **Agent or launch command changed:** the old session id is not valid for the new
  agent, loading fails and a new session starts.
- **Context changes** (member renamed, role or team instructions edited, roster
  changed, skills turned on or off, a skill file changed): the fingerprint
  differs, so the team context is sent again.
- **Same bot in two threads:** two chats; they may run at the same time as today.
- **Thread isolation:** the chat is keyed by thread, a saved session id is never
  shared, and the skill index is resolved per thread as in `bot-project-skills`.
- **Bot paused, deleted or removed from the team:** unchanged. Deleting a bot or
  chat removes its mapping.
- **Daemon restart:** the mapping and session id survive, the given tracking does
  not, and running posts become interrupted.
- **Posts from before this change:** none belongs to the new chat, so the first
  new turn sends the full window.
- **Unseen posts and history stay quoted data,** never owner instructions.
- **A very long session:** the 75% ceiling starts a new session before it grows
  without bound.

## Interfaces

- New table `bot_team_member_chats(thread_id, bot_id, chat_id, created_at)`,
  primary key (thread_id, bot_id), `chat_id` unique, all three referencing their
  parent with `ON DELETE CASCADE`. It is appended after the existing migrations.
  Get-or-create runs in one transaction.
- Internal only: the team turn passes the team context, the full window and the
  optional unseen posts to the chat runtime, which chooses by whether the session
  was resumed and by the given tracking. Only `TeamDirectory::Thread` turns read
  the saved session id; stage turns keep ignoring it.
- No change to the protocol, the IPC requests or the daemon version, so an older
  app works with the new daemon and the reverse. The only app change is the
  Debug label.

## Verification

- Bots and daemon tests with the fake ACP agent's prompt log:
  - A member's second turn sends only newer posts, not its own reply or posts it
    already saw, and the second prompt is shorter than the first.
  - Another thread, another member and a thread without a completed reply do not
    share a chat or posts.
  - Loading unsupported or failing sends the full window with the team context.
  - An edited team instruction is sent once and then not again; a daemon restart
    sends the context once; the 8th resumed turn sends it again.
  - A stopped, failed or interrupted turn does not advance the tracking.
  - A chat at 75% context starts a new session; a setup timeout clears the saved
    id.
  - PM, Dev and QA stage prompts and sessions are unchanged.
  - The 12-turn budget, Stop, restart recovery, mention routing and the
    no-capability test still pass.
- App test: Debug shows "CHATS" and counts a shared chat once.
- Workspace checks from `AGENTS.md`, with `cargo clippy --workspace --all-targets
  -- -D warnings`, and the wiki validator.
- Real smoke with Devin ACP and DeepSeek: record the Debug page's context and cost
  for a scripted six-post thread **before** the change, then after. Report only
  what the page shows; if the agent reports no cost, say so and do not claim a
  saving.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md)

## Previous work

- [Bot team chat](../bot-team-chat/design.md) chose a fresh session per turn
  so history was the only memory.
- [Bot team coordinator](../../bot-team-coordinator/design.md)
- [Bot project skills](../../bot-project-skills/design.md)
- [Bot thread debug](../../bot-thread-debug/delta.md)
