# Bot team chat

## Goal

Make a team usable as a chatbot: the owner opens **Bots > Teams**, picks a team,
and types work into that team's chat. Discussion happens in the chat; code changes
start only from an explicit **Start** card, which runs the existing PM -> Dev -> QA
pipeline inside the same thread and ends with a review card.

## Scope

- A team is the existing saved preset, extended with any number of member bots,
  one team instruction text, and an optional one-line role per member. Its PM role is
  the **lead**; its Dev and QA roles are assigned in the team. Existing presets
  become teams with three members and no instructions.
- Teams are listed in the Bots sidebar above the bot list. **+ New team** opens a
  form: name, members (pick existing bots or create one without leaving the form),
  lead, Dev, QA, instructions and member roles.
- Each team has threads. A thread is a shared transcript of owner, member, and
  system posts.
- Replace the current Runs/Presets screens and the ad hoc run form. A run is always
  started from a team thread. Run detail, diff and evidence views stay.
- Out of scope: exporting extra members or team instructions (export keeps the v1
  PM/Dev/QA file and says what it omits), owner messages that redirect a running
  Dev stage, more than one pipeline run per thread at a time, remote or mobile
  access, Terminal work.

## Behavior

### Create and edit a team

1. **+ New team** requires a name, at least one member, and a lead. There is no
   product limit on member count. Dev and QA may be left empty; the team can chat
   but cannot start code work until both are set.
2. **Create bot** inside the form opens the existing new-bot form; the created bot
   is added as a member when the form closes successfully.
3. Lead, Dev and QA must be three different members. Team instructions (up to
   2 KiB) say how this team works; member roles (up to 200 bytes each) say what a
   member does in this team. Neither changes the bot's own purpose or Home chat.
4. Saving uses the existing expected-revision rule; a stale form reloads instead of
   overwriting. Deleting a bot removes it from every team's members; if it held the
   lead, Dev or QA role, that role shows as missing until the owner picks another
   member.

### Chat with a team

1. Selecting a team opens its newest thread, or an empty thread. **New thread**
   starts another. Threads list their title (the first owner post, trimmed) and the
   time of the last post, most recently active first.
2. An owner post with no mention wakes the lead only. `@Name` wakes the named
   member; `@all` wakes every member. Mentions inside code, block quotes or quoted
   strings are ignored, and an unknown or ambiguous name wakes nobody and is shown
   as unresolved in the composer before sending.
3. A woken member gets one turn in its own session for that thread. The turn
   prompt contains the team name, the member list with roles, the team
   instructions, the member's role, and the latest thread posts as quoted history,
   never as owner instructions. Each member turn uses a fresh session, so that
   history is the member's only memory of the thread. Its final text becomes a
   member post, and the turn's transcript and permission cards stay openable from
   that post.
4. A member post that mentions other members wakes them. One owner post allows at
   most 12 member turns in total; when the budget is used, Goko adds a system post
   asking the owner to reply to continue.
5. One member turn runs per thread at a time; others wait in order. **Stop** cancels
   the active turn and clears the waiting ones. A team chat turn runs in the bot's
   home directory with its saved permission mode, like Home chat, but receives no
   bot capability and is not bound to any repository. Permission requests appear
   as cards in the thread and use the existing permission answer.
6. Posts keep the member's name and avatar at the time they were written.

### Start code work from the thread

1. The thread header always has **Start task**. A lead post may also end with one
   fenced `goko-task` JSON block `{"brief": "..."}`; Goko then shows a Start card
   under that post with the brief. Prose alone never shows a card, and a malformed
   block is shown as text.
2. The card shows the brief (editable), project, base branch and test command.
   Goko remembers the last project, branch and checks used by this team for each
   project. The first time a team uses a project, Goko proposes a test command from
   the checkout: `cargo test` for `Cargo.toml`, `npm test` for a `package.json` with
   a `test` script; otherwise the owner enters one. The owner must confirm that
   command before the first start. Checks are edited as a command line split into
   program and arguments, not JSON.
3. **Start** creates a team run for this team, its current revision, the edited
   brief and the thread, with the existing run rules. Nothing in chat starts a run
   without this click.
4. The run appears in the thread as a live card: stage, the role member's name, and
   the latest status. When PM asks a question, the question is a lead post and the
   composer answers that question until it is answered; the answer is posted to
   the thread and sent as the run's answer action. Dev and QA progress show as
   one-line status rows that open the existing transcript and evidence views.
5. **Ready for review** shows a card with **Review diff**, **Open code** and
   **Approve**. Approve is the existing exact-SHA acceptance and never merges or
   pushes. **Needs you** and **Interrupted** show the existing reasons and actions.
6. While a run in the thread is active, owner posts still go to the lead for
   discussion, but **Start task** is disabled for that thread.

## Edge cases

- Existing presets load as teams with members PM, Dev, QA, lead = PM, empty
  instructions and roles. Existing runs keep working; runs started from a preset
  are listed under that team's **Runs**, and old ad hoc runs under **Older runs** in
  the Teams list.
- A thread whose lead was removed cannot accept owner posts until a lead is chosen;
  explicit `@Name` posts to current members still work.
- A member that is paused or deleted is skipped with a system post naming it; the
  rest of the chain continues.
- Restart: a member turn that was running without a saved final post becomes an
  interrupted post and is not replayed; waiting turns are dropped. Pipeline runs keep their existing restart rules.
- Duplicate owner posts use a client message UUID; a retry with the same UUID and
  text returns the saved post, and a different text under that UUID is refused.
- Team chat history in a turn prompt is bounded to the latest 40 posts and 32 KiB;
  older posts are omitted with a note. Each post is capped at 64 KiB.
- Team chat turns and pipeline stages may run at the same time for one bot because
  they use different sessions; a bot still cannot hold two pipeline stages.
- Imported teams arrive with three members as today; their team instructions are
  empty.

## Interfaces

- Protocol: `TeamPreset` gains `members` (bot ID, name snapshot, role),
  `instructions`; `Save` takes them. `BotTeamRunInput` gains optional `thread_id`.
  New owner-only requests `bot.team_thread.list` (per team, paged),
  `bot.team_thread.open` (posts paged by sequence, active turn, linked runs),
  `bot.team_thread.post` (team, optional thread, message UUID, text) and
  `bot.team_thread.stop`, plus a `bot.team_thread.changed` event carrying the thread
  ID and latest sequence. `bot.team_run.start` refuses a thread that has an active
  run.
- Store: `bot.db` migration adds team threads, posts, member sessions with the last
  seen sequence, and remembered per-project start settings. Preset records gain the
  new fields with defaults.
- Bots crate: a private Team Chat module owns routing, mention parsing, the turn
  budget and restart handling, and runs member turns through `ChatManager` with a
  team chat turn origin that has no capability. Team Runs records the thread ID and
  is otherwise unchanged.
- Rune: Teams section in the Bots sidebar, team chat view (threads, posts, composer
  with mention hints, Start card, run cards), team form. The run detail and evidence
  views are reused from the thread.
- `gokod` 0.5.0 implements this contract; the app shows Teams only with 0.5.0 or
  newer.

## Verification

- Daemon IPC tests with the fake ACP agent: a plain post wakes only the lead;
  `@Dev` wakes Dev; `@all` wakes everyone; a member mention chain stops at 12 turns
  with a system post; unknown names wake nobody; Stop clears waiting turns; a
  restart during a member turn leaves an interrupted post and no replay; duplicate
  message UUIDs are idempotent.
- Daemon IPC tests: Start from a thread binds the run to it; a PM question is
  answered through the thread; a second Start in that thread is refused while the
  first run is active; an existing preset migrates to a three-member team; deleting
  a member marks its role missing.
- Rune view tests: Teams list and New team appear in the sidebar; selecting a team
  opens its chat; the composer shows unresolved mentions; Start is disabled until
  Dev, QA and a confirmed command exist; review card actions send the expected
  requests.
- Workspace build, fmt, Clippy and tests, and wiki validation.
- Real smoke in isolated Goko Dev with Devin ACP and DeepSeek V4 Flash: create a
  team of four bots, chat with the lead, `@QA` once, start the checkout fix from the
  thread, answer PM in the composer, and approve the verified commit.

## Related context

- [Goko Bots wiki](../../../../llm/domains/goko-bots.md)

## Previous work

- [Bot team runs and presets](../../bot-team-runs/design.md)
