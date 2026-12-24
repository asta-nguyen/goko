# Delta

Merged into docs/llm/: 2026-11-25

## ADDED Requirements

### BOT-team-runs

Page: `docs/llm/domains/goko-bots.md`
Search: Checked the BOT domain and open deltas; standalone project runs and Home chat requests do not cover a team pipeline or commit-bound verification.

Requirement:

````md
### BOT-team-runs

The system SHALL let the owner start a durable one-project team run with PM, Dev and QA bots and approved check invocations; block Dev while PM needs an owner answer; obtain Dev's committed changes from Git; run the approved checks against the exact candidate in a separate detached checkout; require passing check evidence and a QA pass before owner review; and bind acceptance to the verified commit without pushing, merging, or replaying uncertain work.

#### Scenario: PM needs a product decision

- GIVEN the owner starts a team run without saying whether coupon discounts apply to shipping
- WHEN PM returns a valid clarification request
- THEN Goko records the question and starts no Dev work until the owner answers and PM produces a valid brief

#### Scenario: QA fails and Dev delivers a repair

- GIVEN one approved test fails on Dev's first commit
- WHEN the team repairs the change and Dev delivers a different commit
- THEN Goko preserves the failed result, verifies the new commit in a fresh detached checkout, and does not carry old evidence into the new attempt

#### Scenario: Proof is missing or stale

- GIVEN QA reports pass but check evidence is missing or failing, or the delivered branch moves before acceptance
- WHEN the owner opens the run or attempts to accept
- THEN the missing or failing evidence cannot make the run ready for review and the moved branch cannot be accepted using the earlier results

#### Scenario: The daemon restarts during an uncertain step

- GIVEN a stage launch was recorded but its final outcome was not
- WHEN the daemon restarts
- THEN the team run is interrupted, its worktrees, transcripts and recorded evidence remain, and Goko does not rerun that step automatically

#### Scenario: The owner accepts a verified candidate

- GIVEN the delivered commit is unchanged and every approved check exited zero for that SHA with a valid QA pass
- WHEN the owner accepts that exact candidate
- THEN Goko records acceptance and keeps its diff and evidence without pushing or merging

Evidence: `crates/bots/src/team_runs.rs`, `crates/bots/src/team_checks.rs`, `crates/app-core/src/worktrees.rs`, `crates/daemon/tests/bot_team_runs_ipc.rs`, `apps/rune/src/bots/team_runs.rs`
````

### BOT-team-presets

Page: `docs/llm/domains/goko-bots.md`
Search: Checked the BOT domain, retired IDs and open deltas; no existing requirement covers saved team rosters or their transfer between app installs.

Requirement:

````md
### BOT-team-presets

The system SHALL let the owner save multiple named PM, Dev and QA presets that can reuse local bots, start a run with a snapshot of a selected preset, and export one preset as versioned JSON containing only shareable configuration, with reviewed imports creating a new independent preset and three local bots without starting work or modifying existing bots.

#### Scenario: The same bots do two kinds of work

- GIVEN two presets use the same three bots with different role guidance
- WHEN the owner chooses one preset for a run and then edits that preset
- THEN the admitted run keeps its original roster and guidance, the second preset is unchanged, and the owner still supplies the project, base and check invocations for each run

#### Scenario: A teammate imports a preset

- GIVEN a valid team JSON file without device-specific commands, paths, credentials, permissions, or private history
- WHEN the receiver reviews the roles and confirms creation
- THEN Goko creates a new preset, three new bots with local defaults and empty Home chats, and no agent process or worktree

#### Scenario: Import cannot finish safely

- GIVEN a file has an unsupported format or forbidden field, or a reviewed name became occupied before confirmation
- WHEN the owner tries to import
- THEN Goko explains what must be fixed without overwriting or creating a partial team

#### Scenario: A bot is no longer available

- GIVEN a saved preset refers to a bot that was deleted
- WHEN the owner opens that preset or attempts to use it
- THEN the role is marked missing and the preset cannot start a run until the owner explicitly chooses its replacement

Evidence: `crates/bots/src/team_presets.rs`, `crates/bots/src/team_runs.rs`, `crates/daemon/tests/bot_team_presets_ipc.rs`, `crates/daemon/tests/bot_team_runs_ipc.rs`, `apps/rune/src/bots/team_presets.rs`, `apps/rune/src/bots/team_runs.rs`
````
