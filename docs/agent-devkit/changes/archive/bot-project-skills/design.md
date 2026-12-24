# Bot project skills

## Goal

Let the owner pick a team and start discussing the intended project without
configuring each bot or choosing the same project twice. Keep the project
visible before sending a message or confirming code work, even when the
editor is showing a different project.

## Scope

- Add **Skills** to each existing bot's Settings, with a **Link a project**
  picker, a skill preview, and an unlink action. One bot can link up to 20
  registered local projects. A folder project does not have to be a Git repo
  to supply skills.
- Bots stays in the global header. A bot and team can be reused across
  projects; opening Bots does not bind either one to the editor.
- Personal links apply only to Home Chat. A Team Chat turn uses only
  its thread's project skills, if enabled.
- A thread discusses one registered project or is General. Its project is
  fixed after the first post. Neither the project nor the skill setting
  is exported in team presets.
- Suggest the first added bot as lead on new teams. Dev, QA and Team
  Instructions are optional for chat. Keep existing bot creation and
  model, effort and permission defaults.
- Guide Project run and Team workers to skills in their own checkouts. The
  legacy Team run's PM stage still gets no repository context. This change
  does not enable Coordinator workers or change their authorization. It
  supplies project context and defaults for the existing code setup.
- Out of scope: a global skills catalog, installing or editing skills, syncing
  from another host, adding slash commands, and replacing the ACP adapters.

## Behavior

### First use

- If there is no team, offer **New team**. Ask for a name and one member.
  If there are no bots, reuse **Create bot** in the form and return to
  the same team draft on completion. Default the first added bot as
  **Lead**, show that the lead replies unless someone is mentioned, and
  let the owner change it. Never overwrite an explicit choice or
  default a role on existing or imported teams. Put Dev, QA and Team
  Instructions under an optional settings disclosure on creation.
  Explain missing roles at code setup, not as an error in ordinary chat.
- In a selected team, **New thread** opens a draft. Prefill the editor's
  project only if it is registered, available and in the current workspace.
  Show its name with **Change**; never prefill a worktree. Otherwise
  ask the owner to choose an available project or **General chat** before
  sending, rather than guessing from a recent run or bot. If no projects
  are registered, point to the existing **Add Project** action. A folder
  project can be used for chat without Git.
- Above the first message show **Project: Checkout** and **Skills from
  Checkout** (or **Skills off**). Use one line of help: bots can read
  skills from trusted projects; choosing a project does not start code
  work. **Skills** shows count, names, descriptions and a **Use project
  skills** toggle (on by default). Do not make preview a mandatory step or
  ask for a second project. General has no project skills. Next to the
  input, name the default recipient and explain `@Name`. Sending the first
  message saves the displayed selection before any member runs; entering
  a draft alone does not create a thread.

### Working across projects

- Show the saved project next to the composer and in the thread list.
  If it differs from the available editor project, show **Thread:
  Checkout / Editor: Payments** and **New thread for Payments**. Open a
  separate draft for Payments; do not copy Checkout's message, transcript,
  or code settings. Keep unsent text with its own thread or draft in the
  current app session. Switching editor projects or worktrees never
  changes an open thread, draft selection, worker, or permission prompt.
- For a saved thread, **Skills** can preview or toggle the same project's
  skills, not change projects. Changes apply from the next turn and
  do not cancel work or clear history. Show errors near the affected
  control with a recovery action. In narrow windows, wrap context before
  hiding it. Support keyboard operation; don't rely on hover or color for
  a mismatch or unavailable state.

### Setting up code work

- Show **Chat only** until code work is configured. Reuse the existing
  code-task or target sheet only when the owner needs it. Carry the
  thread's project into that sheet without another project picker.
  General threads can still choose a code project explicitly in the
  existing sheet; this does not add a chat skill source.
- Use the last valid base branch saved for the same team and project.
  Otherwise suggest the branch checked out at the registered project
  root if present in the available refs, not the editor's worktree
  branch. If neither exists, require the owner to choose a branch.
  Reuse the last saved check commands for the same team and project,
  or suggest `cargo test` when `Cargo.toml` is present and `npm test` when
  `package.json` defines a test script, using the existing detection.
  Otherwise leave the commands empty and say what to enter. Mark remembered
  values or suggestions and let the owner edit both fields.
- Show project, branch, exact commands and that code uses a separate
  worktree before confirmation. Keep trust unchecked each time the sheet
  opens and reset it when the owner changes the project, branch, or
  commands. Suggested values do not authorize a worker or checks.
  Keep the existing approval and exact-commit verification rules. Show
  the actual run project on progress, review and permission surfaces,
  not the project currently open in the editor.

### Skill discovery and delivery

Under Bots > bot > Settings > Skills, keep the project picker, preview and
link action for Home Chat. A project without skills can be linked to pick up
skills added later. Unlinking affects the next turn, not the current turn or
existing history. Linking does not choose a worktree or authorize commands.

1. Discover skills in `.agents/skills/`, falling back to `.claude/skills/`
   only if the first folder yields no valid skill. A `SKILL.md` must be a
   regular file and declare nonempty `name` and `description` strings in
   frontmatter. Use the canonical project root for discovery and admit only
   skill directories inside that root. The daemon reads metadata only; it
   does not execute files. Preview shows names and descriptions by source.
2. Home Chat can get personal links. Team Chat uses its own thread history
   and only the saved project's skill index if enabled and available.
   Never fall back to personal links, the editor, the code target, or
   another thread's session. Give a bounded index of names, descriptions
   and paths, including an empty index when a source is disabled or
   removed. Tell the bot to read the relevant `SKILL.md` and name the skill
   and project in worker briefs. Team Instructions define the role and
   scope; skills guide how to do that work. Ignore conflicting skill
   directions and ask the owner when the task cannot be resolved within
   its scope. This is prompt guidance, not enforcement. No link changes
   the chat working directory, permission mode or daemon capability.
3. For the built-in Claude ACP adapter, also offer a Goko-managed skill-only
   directory through its `additionalRoots` session metadata. It must contain
   only admitted skill links under `.claude/skills/`, not the project roots,
   repo instructions, settings, or hooks. If linked skills change and the
   current Claude launch has the old index, refresh the launch before the next
   turn using the existing session-resume path. Never interrupt or replay a
   turn for a skill change. Devin, the current Codex ACP adapter, and other
   adapters use the index and read on demand. Show that mode in the Skills
   section; do not say a skill was followed just because it was offered.
4. A worker receives the index from the actual checkout it will use, not the
   personal links or the project selected for Team Chat. Tell it to read the
   applicable `AGENTS.md` or `CLAUDE.md` in that checkout and read a named
   skill there before carrying out the task. If it is absent in that checkout,
   the worker reports it rather than reading the original repo's copy. Worker
   reports can name the skill used; only the existing run checks verify code
   outcomes.

The built-in Claude adapter accepts `additionalRoots` on its ACP session
requests, but that is not a portable ACP feature. Do not send adapter-specific
settings to custom launch commands, copy project config into bot homes, or
replace an adapter to get native discovery.

## Edge cases

- Existing bots start with no links. Repeating a link or unlink is idempotent.
  A request for a new unknown or unavailable project is refused without
  changing the selection. A saved project that is later removed or moved stays
  visible as unavailable and can be unlinked. Deleting a bot removes its links.
- Existing threads keep history, targets and runs without inferring a chat
  project from them. If a saved project becomes unavailable, keep its
  identity and history, show **Project unavailable**, stop delivering skills,
  and refuse new code work against it. Offer a separate new thread, not
  an automatic replacement. If a draft project disappears before Send,
  refuse without creating a thread; keep its text and let the owner pick
  a project or General. Ignore late preview, save or branch replies from
  other threads, drafts, projects or sheets.
- A project with zero skills still supports chat; show **No skills found**.
  If Git branches or required checks are missing, explain what code setup
  needs rather than blocking chat. Keep existing busy and Stop behavior;
  the same bot in another thread cannot reuse the active session or worktree.
- Bound discovery to four directory levels below each skills folder, 256 visited entries per source
  folder and 16 KiB of metadata read per file. Bound the prompt index to 12 KiB
  without splitting a UTF-8 code point. Keep same-name skills distinguishable
  by project and path. Report omitted entries when discovery or index limits
  truncate the list. Do not follow a `SKILL.md` symlink or a directory link
  outside the chosen root, and do not revisit a directory through an alias.
- A missing or unreadable skill is skipped. A project scan error does not
  fail a chat turn. If the Claude skill directory cannot be prepared, start
  without extra roots and with the current index; do not attach a stale root.
  Changes only affect links that Goko manages, never owner-created skill files.
- Linking a skill means trusting that project's skill instructions as bot
  input. It does not make a worktree a sandbox and cannot bypass permissions.
  Metadata is rendered as data, not as additional instructions or commands.

## Interfaces

- Owner-only `bot.skill_projects.list { bot_id, project_id? }` returns the
  linked projects and an optional preview for the supplied registered project
  ID. Each source has its ID, current display name, availability, skill
  metadata, and a truncation indicator. The view describes how the selected
  bot's resolved adapter is offered skills (Claude extra roots plus the index,
  or read on demand), not whether it used them. The picker reuses the local
  project registry; there is no path parameter.
- Owner-only `bot.skill_projects.set { bot_id, project_id, linked }` returns
  the updated view. One atomic link or unlink prevents simultaneous edits to
  distinct projects from replacing each other. Append storage keyed to the
  bot in `bot.db`, with bot deletion cleanup; store only project IDs, not
  copies of skill content.
- Append a nullable `project_id` and default-false `project_skills_disabled`
  flag to `bot_team_threads` and expose them in `TeamThread`. Assign the
  project only on creation; the approved execution target is separate.
  Owner-only `bot.team_thread.preview_skill_project { project_id }` returns the
  existing `BotSkillProject` metadata without saving. Owner-only
  `bot.team_thread.set_project_skills { thread_id, enabled }` toggles skills
  only on a project thread, returns the updated thread and emits the existing
  thread-changed event. Neither request accepts a path or launches a turn.
- `bot.team_thread.post` accepts optional `project_id` and
  `project_skills_disabled` for new threads. Validate a supplied project via
  the registry and save both choices before scheduling the first turn. An
  unchanged message-ID replay returns the existing thread/post without
  reapplying settings or waking another turn. Refuse reused IDs with a
  different team, thread, requested project or text. Further posts cannot
  modify the saved project or skill setting.
- Starting a linked `BotTeamRun` or saving a Coordinator `ThreadTarget`
  refuses a project other than the thread's saved project, if bound, before
  starting work or remembering a new target. An unbound thread retains
  the explicit target contract. Standalone Project runs are unaffected.
- `crates/bots/src/project_skills.rs` owns persistence, bounded discovery, and
  the index used by both Settings and the bot prompt. Use the existing
  `ChatManager` launch path and typed Claude-only session metadata for the
  managed root. Use the existing worker checkout and prompt paths.
- `gokod` 0.7.0 still gates the personal Skills section. Gate thread project
  controls and Home-only copy on `gokod` 0.8.0. Rune must not send the new
  fields or requests to older daemons; with 0.7.x, explain in Team Chat
  that the older daemon still uses each bot's personal links. The Coordinator
  target request shape and existing bot and team settings remain compatible.

## Verification

- Bot and real-daemon IPC tests for persistence, previews, source precedence,
  bounds, symlink refusal, missing projects, capability refusal, and a link
  surviving restart. Fake ACP tests inspect the current turn's prompt and
  Claude session metadata and exercise unlink on an open Home Chat. Test the
  same bot in Home Chat, two threads with distinct projects, and General.
  Cover the first message and replay, mentions, toggling, restart,
  unavailable and invalid projects, owner-only requests and mismatched
  code target refusal. Confirm a worker sees only the pinned checkout's
  skills. Use isolated fixture repos and homes.
- Rune tests and headless snapshots for Bot Settings and a first team,
  draft with and without active project context, A-to-B switch with
  unsent text and late replies, preview and toggle, old-daemon gating,
  and code setup with and without saved values. Check the keyboard flow
  and destination labels in normal and narrow Goko Dev windows with
  fixture data. Do not count headless checks as native interaction.
- Real Goko smoke with Devin ACP and DeepSeek V4.1: distinguish a personal
  skill from the thread skill using values that appear only in the files.
  Run a separate Project run to prove it uses the pinned worktree. The
  end-to-end case where the lead names the thread skill for a worker and
  Goko verifies the exact commit still depends on the separate Coordinator
  change; do not count a separate Project run as proof of that integration.
  Confirm Claude sees the native skill using the actual built-in adapter,
  including removal on the next turn. Run workspace checks and validate
  the Bots wiki.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md)

## Previous work

- [Bot team chat](../../archive/bot-team-chat/design.md)
- [Bot team coordinator](../bot-team-coordinator/design.md)
