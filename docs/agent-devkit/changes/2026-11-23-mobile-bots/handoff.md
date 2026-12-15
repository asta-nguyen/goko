# Handoff: Mobile Bots

## Objective

Continue with remote access for bots only. Do not expand terminal remote access. Distinguish controlling a bot from another device from executing its agent on another host.

## State

- Phase: brainstorm; existing [design](design.md), [tasks](tasks.md), and [delta](delta.md) need a scope refresh.
- Approval: pending. The latest direction narrows the next change to bots; it does not approve the existing plan as written.
- `feat/mobile-bots` at `8ae542d` combines the older Bots core and mobile terminal bridge. The untracked Mobile Bots design, plan, and delta predate this handoff. The bridge serves shared terminal sessions; no bot relay or off-host worker provisioning exists here.
- `test/bots-all` is the current local implementation baseline, with uncommitted UI and project-run changes. Do not treat the Mobile Bots merge as containing that newer source.

## Decisions

- The owner accepted the current local UI milestone after seeing the project-run detail. The supplied screenshot shows target, transcript and Ready for review; it does not show the Open worktree transition.
- Home chats can call other bots on the same daemon: `question` and `handoff` start a recipient turn and return an answer; `status` is a notification only. This is reactive coordination, not a scheduler.
- Local Project runs are owner-started and use a dedicated Git checkout. A project worker has no bot capability and cannot ask or hand off to another bot itself.
- Scope for the next slice: bots, not new terminal controls. Use Goko terms or role labels for external design references.

## Evidence

- `cargo test -q -p daemon --test bots_ipc` on `test/bots-all` — 23 passed, exit 0.
- `git worktree list` and `git log -5 --oneline feat/mobile-bots` — found the mobile-bots worktree and its merge baseline.
- Inspected `crates/remote/src/{bridge,wire}.rs` in this worktree: current sharing and live wire messages target terminal sessions. The Mobile Bots plan is pending.

## Changed files

- `docs/agent-devkit/changes/2026-11-23-mobile-bots/handoff.md` — checkpoint only; no source, prior plan, or Git history changed.

## Remaining work

1. Separate the two meanings of remote. Recommended first slice: a phone can access an explicitly shared bot, with Chat, Send, Stop, and permission answers; the agent and its worktree stay on the Goko host. Do not add terminal features.
2. Refresh the Mobile Bots plan against the newer local Bots interface before implementation. Preserve the dirty local worktree; carry forward its changes deliberately rather than assuming they are merged.
3. If the goal instead is execution on another host, plan that separately: an explicit host and registered repo, that host's own worktree and ACP worker, and durable run status visible to the owner. A remote-tracking Git ref is not remote execution.

## Risks and blockers

- Sharing must be opt-in per bot. Scope every chat/history/permission operation and streamed event to the grant; revoking a grant must cut off future access. Do not expose daemon owner credentials or the terminal request surface to a bot-only client.
- Do not promise remote project runs or cross-host bot chaining from the old Mobile Bots draft. Neither is implemented.

## Next action

Confirm whether remote means phone access or execution on a different machine, then refresh the existing pending scope before writing code.
