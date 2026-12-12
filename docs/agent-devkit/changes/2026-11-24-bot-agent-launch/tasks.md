# Bot agent launch tasks

## Design

[Bot agent launch: launch specs, model and effort, permission modes](design.md)

## Global Constraints

- Permission mode wire values are exactly `ask`, `accept-edits`, `auto`, `full-access`, `read-only`.
- `gokod` is 0.3.0; the app enables Bots for `gokod` 0.3.0 or newer (`version_at_least(&version, (0, 3, 0))`).
- New wire names: request `bot.agent.options`, event `bot.chat.usage`. `bot.agent.options` is owner only: it is not added to `bot_request_allowed`.
- A configuration option is found by its `category` (`model`, `thought_level`, `mode`), never by its id.
- An empty stored agent command means "use the launch spec".
- Timeouts: the options probe 60 seconds end to end; `session/set_config_option` 10 seconds. Options cache: 10 minutes per agent id and command.
- No transport trait: ACP-specific turn code moves to `crates/bots/src/acp_driver.rs`; change 2 adds its own module.
- `bot.db` migration 2 only adds columns and updates rows; no table is rebuilt.
- Code is written by the worker (Devin CLI, model `deepseek-v4-1-flash-1017-max`, `--permission-mode dangerous`) in `/Users/nus/projects/goko-bot-launch`, one task at a time from a brief that names its files, acceptance checks, and verify commands. The worker never stages or commits. The orchestrator reviews each diff against the task, runs the verify commands itself, and returns at most three line-specific points on a fail; after two failed attempts it finishes the task itself.
- Every task leaves `cargo build --workspace`, `cargo fmt --all -- --check`, and `cargo clippy --workspace -- -D warnings` passing.

## Impact map

```text
Entry: apps/rune/src/bots/create.rs::form_view (create/edit dialog) and apps/rune/src/bots/state.rs::{create_bot, update_bot, send_draft, follow_agent_changes}
Flow: dialog → bots/state.rs → protocol Request::{BotCreate, BotUpdate, BotChatSend} → crates/daemon/src/server.rs dispatch → crates/bots/src/service.rs::{create, update, chat_send} → crates/bots/src/store.rs::{create_bot, update_bot} and crates/bots/src/chat.rs::ChatManager::send → start_turn → run_turn → execute_turn → app_core::acp::{parse_command, Connection::connect_in, Connection::open_session, Connection::load_session, SessionHandle::prompt} → handle_update / handle_permission
State changes: bot.db `bots` (migration 2 adds `permission`, `model`, `effort`; rewrites Phase 1 `permission`/`agent_command` values); chat journal (`error` notices); in-memory usage per chat; in-memory options cache
External effects: agent processes spawned for turns and probes; ACP `session/set_config_option`, `session/close`, `session/delete`; events `bot.chat.usage`, `bot.updated`
Change candidates: crates/app-core/src/acp.rs, crates/app-core/tests/fixtures/fake_acp_agent.py, crates/protocol/src/bot.rs, crates/protocol/src/message.rs, crates/bots/src/{schema.rs, store.rs, service.rs, chat.rs, preamble.rs, lib.rs, launch.rs (new), acp_driver.rs (new), options.rs (new), item.rs}, crates/daemon/src/server.rs, crates/daemon/Cargo.toml, crates/daemon/tests/bots_ipc.rs, apps/rune/src/{daemon.rs, chrome.rs, bots.rs, view_tests.rs}, apps/rune/src/bots/{state.rs, create.rs}, AGENTS.md, README.md
Verification: cargo test -p app-core acp; cargo test -p protocol; cargo test -p bots; cargo test -p daemon --test bots_ipc; cargo test -p goko-rune bots; cargo test --workspace; manual real-agent check; agent-desktop app check
Verified at: 8b7f048d0d5f595fc56f0c8ab853e0c3c5a4bb3f
```

## Tasks

Baseline on `8b7f048`: `cargo fmt --all -- --check` and `cargo test --workspace` passed with Zig 0.16 before source edits.

Final automated checks: `cargo fmt --all -- --check`, `cargo build --workspace`, `cargo clippy --workspace -- -D warnings`, and `cargo test --workspace` passed (1,921 passed, 0 failed, 15 ignored). `target/debug/gokod --version` prints `gokod 0.3.0`.

### Task 1 — ACP client: configuration options, set_config_option, session delete, preset command

Files: crates/app-core/src/acp.rs::{ConfigOption, ConfigValue, Connection::open_session_inner, Connection::load_session, Connection::session_handle, SessionHandle, SessionHandle::config_options, SessionHandle::set_config_option, SessionHandle::delete, Capabilities, parse_capabilities, preset_command}; crates/app-core/tests/fixtures/fake_acp_agent.py
Interfaces: produces `ConfigOption { id, name, category: Option<String>, current: String, values: Vec<ConfigValue> }`, `ConfigValue { value, name, description: Option<String> }`, `SessionHandle::config_options() -> &[ConfigOption]`, `SessionHandle::set_config_option(&mut self, config_id: &str, value: &str) -> Result<Vec<ConfigOption>, AcpError>` (async, stores the returned list), `SessionHandle::delete()` (async, best effort), `Connection::supports_delete() -> bool`, and `pub fn preset_command(agent_id: &str) -> Option<&'static str>` for Tasks 4, 5, 6, 8.
Change: parse `configOptions` from the `session/new` and `session/load` results: `select` options only (skip `boolean` and unknown types), grouped values flattened in order, `currentValue` as `current`. Track `sessionCapabilities.delete`. `set_config_option` sends `session/set_config_option { sessionId, configId, value }` bounded by 10 seconds; an agent error or timeout is an `AcpError`. `delete` sends `session/delete { sessionId }` only when advertised, bounded like `close`. The fake agent gains case `config`: `session/new` and `session/load` return a `model` option (category `model`, one plain value and one group of two), a `thought_level` option, a `mode` option (`default`, `plan`), and a boolean option; `session/set_config_option` logs `{"event":"set_config_option","configId":...,"value":...}` and returns the updated list, or JSON-RPC error -32602 for an unlisted value; `initialize` advertises `sessionCapabilities.delete` and `session/delete` logs `session_delete`. Existing cases and the commit-message path are unchanged.
Verify: `cargo test -p app-core acp` with new tests `config_options_come_from_session_new` (four values flattened in order, boolean skipped), `load_session_keeps_its_config_options`, `set_config_option_returns_the_new_values` (log has the event; `config_options()` shows the new current), `an_unlisted_config_value_is_an_error`, `delete_is_sent_only_when_advertised` (case `config` logs `session_delete`; case `ok` sends nothing), `preset_command_names_the_built_in_command` (`devin` → `DEVIN_PERMISSION_MODE=auto devin acp --model swe-2-flash-max`, unknown → None); all existing acp tests pass.
Progress: done
Result: `cargo test -p app-core acp` passed (51 tests); grouped options, new/load, configuration errors, and advertised deletion verified.

### Task 2 — Protocol: permission modes, model and effort, agent options, usage

Files: crates/protocol/src/bot.rs::{PermissionMode, BotInfo, BotCreate, BotUpdate, BotChoice, BotCost, BotUsage, BotAgentOptions, BotChat}; crates/protocol/src/message.rs::{Request::BotCreate, Request::BotUpdate, Request::BotAgentOptions, Event::BotChatUsage, tests}; compile-through edits only in crates/bots/src/{chat.rs, preamble.rs, store.rs, service.rs, item.rs}, crates/daemon/src/server.rs, crates/daemon/tests/bots_ipc.rs, apps/rune/src/bots/{state.rs, create.rs}, apps/rune/src/view_tests.rs
Interfaces: produces the wire types in the design's Protocol section for every later task.
Change: `PermissionMode` becomes `Ask`/`AcceptEdits`/`Auto`/`FullAccess`/`ReadOnly` with `as_str`/`parse` for the five wire values. `BotInfo`, `BotCreate`, `Request::BotCreate`, `BotUpdate`, `Request::BotUpdate` gain `model: Option<String>` and `effort: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`). Add `BotChoice`, `BotCost`, `BotUsage`, `BotAgentOptions` as in the design, `BotChat.usage: Option<BotUsage>` (default, skipped when none), `Request::BotAgentOptions { id, agent: BotAgent, refresh: bool }` renamed `bot.agent.options` (`refresh` defaults to false), `Event::BotChatUsage { chat_id, usage }` renamed `bot.chat.usage`. Compile-through: existing struct literals get `model: None, effort: None` / `usage: None`; the daemon passes model and effort through to `BotService::create`/`update` unchanged; `chat.rs::handle_permission` treats `FullAccess` as Phase 1 `Auto` (first allow) and `AcceptEdits`/`Auto` as `Ask` (card); `preamble.rs::permission_text` gets one sentence per mode (`ask`: every request waits for the owner; `accept-edits`: edits are approved by the agent, other requests wait for the owner; `auto`: the agent's own reviewer approves what it judges safe, other requests wait for the owner; `full-access`: the daemon answers every request with the first allow option, dangerous, chosen by the owner; `read-only`: only reads, searches, and fetches are allowed, do not try to write); `create.rs` keeps its three buttons with `FullAccess` in place of `Auto`; tests that used `auto` for allow-everything use `full-access`. `server.rs` answers `bot.agent.options` with `invalid_argument` "not implemented yet" until Task 7.
Verify: `cargo test -p protocol` with new round-trip cases for each permission value, `bot.agent.options` (with and without `refresh`), `bot.chat.usage` (with and without `cost`), `BotChat.usage`, and model/effort on create and update (absent fields parse as None); `cargo test --workspace` passes.
Progress: done
Result: `cargo test -p protocol` passed (25 tests); new events and requests round-trip and omitted fields remain compatible.

### Task 3 — Store: migration 2 and the new bot fields

Files: crates/bots/src/schema.rs::MIGRATIONS; crates/bots/src/store.rs::{BotRecord, NewBot, BotChanges, BotStore::create_bot, BotStore::update_bot, row_to_bot, BotRecord::info}; crates/bots/src/service.rs::{BotService::create, BotService::update}
Interfaces: consumes Task 2's `PermissionMode`, model, and effort; produces `BotRecord { permission_mode, model: Option<String>, effort: Option<String>, agent_command (may be empty) }` for Tasks 4–6.
Change: append migration 2: `ALTER TABLE bots ADD COLUMN permission TEXT NOT NULL DEFAULT 'ask' CHECK (permission IN ('ask','accept-edits','auto','full-access','read-only'))`, `ADD COLUMN model TEXT`, `ADD COLUMN effort TEXT`; then `UPDATE bots SET permission = CASE permission_mode WHEN 'auto' THEN 'full-access' WHEN 'read-only' THEN 'read-only' ELSE 'ask' END`; `UPDATE bots SET permission = 'accept-edits' WHERE agent_id = 'devin' AND permission = 'ask'`; `UPDATE bots SET agent_command = ''` where (`agent_id`, `agent_command`) is one of (`devin`, `DEVIN_PERMISSION_MODE=auto devin acp --model swe-2-flash-max`), (`opencode`, `opencode acp`), (`claude`, `npx -y @zed-industries/claude-agent-acp`), (`codex`, `npx -y @zed-industries/codex-acp`), (`gemini`, `gemini --experimental-acp`). Reads use `permission`; writes set `permission` and `permission_mode` (`full-access` → `auto`, `read-only` → `read-only`, else `ask`). Store and return model and effort; an update with `Some("")` stores NULL. `service.rs` accepts an empty agent command (skip `parse_command` for it) and validates a non-empty one as before; it rejects a model or effort longer than 256 bytes or containing a control character with `invalid_argument`. Update the schema comment: later migrations add columns, never rebuild.
Verify: `cargo test -p bots` with new store tests `migration_2_converts_phase_1_rows` (a database created with migration 1 only, holding an `auto` Claude bot with the built-in command, a Devin `ask` bot, a `read-only` bot with a custom command → `full-access` with empty command, `accept-edits` with empty command, `read-only` with the custom command kept), `model_and_effort_round_trip_and_clear`, `permission_mode_column_keeps_its_check` (a `full-access` bot writes `auto` to `permission_mode`); reopening an up-to-date database changes nothing.
Progress: done
Result: `cargo test -p bots` passed; Phase 1 migration, legacy column check, and clearing model/effort verified.

### Task 4 — Launch specs

Files: crates/bots/src/launch.rs (new)::{LaunchSpec, ModeApply, Launch, spec_for, resolve, offered_modes, default_mode}; crates/bots/src/lib.rs
Interfaces: consumes Task 3's `BotRecord` (its stored command is already empty or custom); produces `resolve(record) -> Result<Launch, BotError>` with `Launch { spec: AcpSpec, mode_value: Option<String> }` (the `mode` option value to set, if any), `offered_modes(agent_id) -> &'static [PermissionMode]`, `default_mode(agent_id) -> PermissionMode`, and `ModeApply` per (agent, mode) for Tasks 5, 6, 8.
Change: encode the design's launch-spec table exactly, for `devin`, `claude`, `opencode`, `gemini`, `codex`. `resolve`: an empty command uses the spec's program, args, and env; a non-empty one uses `app_core::acp::parse_command`; then the mode's env (OpenCode `OPENCODE_PERMISSION` JSON strings exactly as in the design) or args (Gemini `--approval-mode <value>`) are appended, then the bot's extra arguments. A mode the agent does not offer, or an unknown agent id, is `invalid_argument` naming both.
Verify: `cargo test -p bots launch` with a table test covering every offered (agent, mode) pair → program, args, env, and `mode_value` exactly as the design's table, plus: a custom Devin command keeps its own words and gets `mode_value`; extra arguments come last; Devin `ask` and Claude `auto` are rejected; `default_mode("devin")` is `accept-edits`.
Progress: done
Result: `cargo test -p bots` passed; all offered mappings, custom commands, and rejection of unsupported modes (including Codex `read-only`) covered.

### Task 5 — Turn runtime: driver module, option application, permission answers

Files: crates/bots/src/acp_driver.rs (new); crates/bots/src/chat.rs::{execute_turn, handle_update, handle_permission, first_allow, first_reject, LiveSession}; crates/bots/src/lib.rs; crates/app-core/tests/fixtures/fake_acp_agent.py
Interfaces: consumes Task 1 (`config_options`, `set_config_option`), Task 3 (`BotRecord.model/effort/permission_mode`), Task 4 (`resolve`); produces `acp_driver::{start, apply_options, answer_mode}` used by `chat.rs`, and the per-session current option values used by Task 6's usage work.
Change: move process start, session open/load, option application, update translation, and the mode-based permission decision from `chat.rs` into `acp_driver.rs`; `chat.rs` keeps queueing, persistence, capabilities, events, and idle shutdown. Start uses `launch::resolve` plus the existing `GOKO_*` environment. Before each prompt: for model (category `model`), effort (`thought_level`), and the launch's `mode_value` (`mode`), send `set_config_option` only when set and different from the current value. Model/effort that is unlisted, missing, or rejected → persist one `MessageKind::Error` message "<agent label> does not offer model <value>; the agent's default is used." (or "effort") and continue. A `mode_value` that is unlisted, missing, or rejected → the turn ends `error` with "Could not set <agent label> to <mode>; nothing was sent." before the prompt, except `full-access`. `config_option_update` updates the tracked current values and is not persisted as a message. Permission answers: `ask`/`accept-edits`/`auto` → card (existing flow); `full-access` → first allow; `read-only` → first allow when `tool_call.kind` is `read`, `search`, `think`, or `fetch`, otherwise first reject, or cancel when there is no reject option (a missing kind is rejected). The fake agent gains case `perm_kinds`: one prompt sends three permission requests with kinds `read`, `switch_mode`, and none, each offering `allow_once` and `reject_once`, and logs each answer's `optionId`; and case `config_noload`: like `config` but `session/load` returns no `configOptions`.
Verify: `cargo test -p bots chat` with fake-agent case `config` tests: `options_are_set_only_when_different` (second turn sends no `set_config_option`), `an_unlisted_model_adds_an_error_message_and_continues`, `an_unlisted_mode_fails_closed_without_prompting` (no `prompt` event in the log), `full_access_skips_the_mode_check`, `read_only_rejects_switch_mode_and_unkinded_requests` (fake case `perm_kinds` sending kinds `read`, `switch_mode`, none), `config_option_update_is_tracked_not_persisted`, `load_without_options_sends_every_set_value` (case `config_noload`); existing chat tests pass.
Progress: done
Result: `cargo test -p bots` passed; config deltas, load without options, rejection of absent/unoffered modes, and read-only ACP answers verified.

### Task 6 — Usage and restarts after an update

Files: crates/bots/src/acp_driver.rs; crates/bots/src/chat.rs::{ChatSlot, ChatManager::open_chat, ChatManager::restart_bot, finish_turn}; crates/bots/src/service.rs::BotService::update; crates/app-core/tests/fixtures/fake_acp_agent.py
Interfaces: consumes Task 5; produces `Event::BotChatUsage` emission, `BotChat.usage`, and `ChatManager::restart_bot(bot_id)` called by `BotService::update`.
Change: `usage_update` (`used`, `size`, optional `cost.amount`/`cost.currency`) is kept per chat in memory, emitted as `bot.chat.usage` when it differs from the last one, returned by `open_chat`, and not persisted. `BotService::update` calls `restart_bot` when the agent id, command, extra arguments, or a permission mode whose `ModeApply` is env or args changes: an idle live session is closed now; a running turn's session is closed when the turn finishes; the next turn starts a new process. Model, effort, and `mode`-option permission changes do not restart. The fake agent's `config` case sends one `usage_update` per prompt (cost on even prompts only).
Verify: `cargo test -p bots` with `usage_is_emitted_and_returned_by_open_chat` (event once per change; `open_chat` returns the latest), `a_command_change_starts_a_new_process` (fake pidfile differs on the next turn), `a_model_change_keeps_the_process` (same pid, one `set_config_option`), `a_running_turn_restarts_after_it_ends`.
Progress: done
Result: `cargo test -p bots` passed; usage deduplication and open-chat snapshot, idle/running command changes, and in-process model/effort changes verified.

### Task 7 — Agent options probe and the daemon request

Files: crates/bots/src/options.rs (new)::{OptionsProbe, OptionsProbe::get}; crates/bots/src/service.rs::{BotService::agent_options, BotService::shutdown}; crates/bots/src/lib.rs; crates/app-core/tests/fixtures/fake_acp_agent.py (case `hang_new`: never answers `session/new`); crates/daemon/src/server.rs (dispatch `Request::BotAgentOptions`); crates/daemon/Cargo.toml (version 0.3.0); Cargo.lock; crates/daemon/tests/bots_ipc.rs
Interfaces: consumes Tasks 1 and 4; produces `bot.agent.options` for Task 8.
Change: `agent_options(agent, refresh)`: resolve a launch for the agent with its default mode and no extra arguments, start it in a new temporary directory without `GOKO_BOT_*` variables, `initialize` and `session/new`, read the options, `close` and `delete` the session where advertised, shut the process down, remove the directory; bounded by 60 seconds in total. Build `BotAgentOptions`: models/current from category `model`, efforts/current from `thought_level`, `permission_modes` = `offered_modes` minus any mode whose `mode_value` the `mode` option does not list (a missing `mode` option removes every mode applied by `mode` option), `default_permission_mode` = `default_mode`, or that mode's first offered successor in the order `ask`, `accept-edits`, `auto`, `full-access`, `read-only` when it was removed. Failure (timeout, spawn error, ACP error with its hint) → `error`/`hint` set, empty models and efforts, `permission_modes` = `offered_modes`. Cache successful results for 10 minutes keyed by agent id and command; `refresh` bypasses; concurrent calls for one key share one probe; shutdown kills a running probe. `gokod` becomes 0.3.0.
Verify: `cargo test -p bots options` with the fake agent: `options_list_models_efforts_and_modes`, `a_second_call_uses_the_cache` (one `session_new` in the log), `refresh_probes_again`, `concurrent_calls_share_one_probe`, `a_probe_timeout_returns_an_error_with_modes` (fake case `hang_new`, timeout shortened through a constructor parameter), `the_probe_directory_is_removed`, `delete_is_sent_when_advertised`, `shutdown_kills_a_running_probe`; `cargo test -p daemon --test bots_ipc` with `agent_options_through_gokod` and `a_capability_cannot_ask_for_agent_options`.
Progress: done
Result: `cargo test -p bots` and `cargo test -p daemon --test bots_ipc` passed; cache, refresh, coalescing, timeout, cleanup, and owner-only dispatch verified.

### Task 8 — App: gate, options state, model and effort, Settings follow, usage events

Files: apps/rune/src/daemon.rs::Daemon::supports_bots; apps/rune/src/chrome.rs (gate help text); apps/rune/src/bots.rs (disabled text); apps/rune/src/bots/state.rs::{BotForm, BotsState, PendingKind, create_bot, update_bot, selected_agent, follow_agent_changes, apply_reply, apply_event, request_agent_options}; apps/rune/src/view_tests.rs
Interfaces: consumes Tasks 2 and 7 and `app_core::acp::preset_command`; produces `BotsState.options: HashMap<String, AgentOptionsState>` (`Loading`, `Ready(BotAgentOptions)`, `Failed(BotAgentOptions)`), `BotForm.{model, effort}`, and `BotsState.usage: HashMap<String, BotUsage>` (by chat id) for Task 9.
Change: gate on `(0, 3, 0)` with the text "Bots need gokod 0.3.0 or newer…" in both places. Opening the create or edit dialog, or choosing another agent in it, sends `bot.agent.options` for that agent (`refresh: true` from Retry) unless options for it are already `Ready`. Choosing another agent resets model and effort to none and sets the permission mode to the agent's default when the current one is not in its `permission_modes`. Create/update send model and effort (edit sends `Some("")` to clear). The agent command sent is empty when the Settings command equals `preset_command(id)`, else the Settings command; `follow_agent_changes` sends the same rule. `bot.chat.usage` and `BotChat.usage` fill `usage`.
Verify: `cargo test -p goko-rune bots` with `bots_gate_on_0_3_0` (0.2.0 disabled with the new text; 0.3.0 enabled), `opening_the_dialog_requests_agent_options`, `switching_agent_resets_model_effort_and_mode`, `a_built_in_settings_command_is_sent_empty`, `a_settings_reset_sends_an_empty_command`, `usage_event_is_stored_by_chat`; existing bots view tests pass.
Progress: done
Result: `cargo test -p goko-rune bots` passed (32 tests); gate, options request, agent change, Settings command normalization, and usage state verified.

### Task 9 — App: dialog controls and header

Files: apps/rune/src/bots/create.rs::{form_view, permission_row, model_select, effort_select}; apps/rune/src/bots.rs::header; apps/rune/src/view_tests.rs
Interfaces: consumes Task 8's state.
Change: below Agent, a Model `rune_kit::Combobox` ("Agent default (<current model name>)" first, then models by name; selecting sets `BotForm.model`) and, when efforts exist, an Effort combobox the same way; "Loading models…" while loading; on failure the error, the hint, and a Retry button; "This agent does not report its models; use Extra arguments." when ready with no models. The permission row shows only `permission_modes`, labelled Ask, Accept edits, Auto, Full access, Read only, with the selected mode's line from the design under it (Full access in the danger color). The header shows the model's name (or "Agent default"), the effort when set, and usage as "53k / 262k context" plus " · $0.03" for USD or " · 0.03 <currency>" otherwise (token counts: below 1000 as is, else rounded thousands with `k`; cost with two decimals).
Verify: `cargo test -p goko-rune bots` with `dialog_lists_models_and_efforts`, `dialog_shows_only_offered_modes` (Devin options without `ask` → no Ask button), `full_access_shows_the_danger_line`, `options_error_shows_hint_and_retry`, `no_models_shows_the_extra_arguments_note`, `header_shows_model_effort_and_usage` (15022/200000 + 0.0264 USD → "15k / 200k context · $0.03"), `header_without_cost_shows_context_only`.
Progress: done
Result: `cargo test -p goko-rune bots` passed (32 tests); offered modes, model/effort controls, retry, empty models, danger text, and usage formatting verified in the view harness.

### Task 10 — Documentation

Files: AGENTS.md (Verification: `gokod` 0.3.0 gate, new tests); README.md (Bots section: launch specs, model and effort, permission modes, usage, gokod 0.3.0); docs/llm/domains/goko-bots.md through `document-wiki` applying delta.md at completion
Interfaces: consumes Tasks 1–9.
Change: orchestrator-written. Describe current behavior only; README names the five modes and which agents offer which, and the Gemini/Codex verification limit.
Verify: every `Evidence:` path in the merged wiki blocks exists; README and AGENTS.md mention 0.3.0 and no longer 0.2.0 for Bots (`rg -n "0\.2\.0" README.md AGENTS.md` shows no Bots gate).
Progress: done
Result: Wiki validator passed (11 pages, 96 requirements); both delta baselines match the prior page and all five applied blocks match the current page. README and AGENTS.md report the 0.3.0 gate.

### Task 11 — Real-agent and app check

Files: none (records results in this task)
Interfaces: consumes the built `target/Goko.app` and `gokod` 0.3.0.
Change: orchestrator-run. With real agents on this machine: Devin, Claude, and OpenCode list models in the dialog; a bot on a chosen model runs on it (the `set_config_option` reply shows it); Claude and OpenCode `ask` show a permission card for a file write; Devin `accept-edits` writes without a card; `read-only` on each does not write; the header shows usage. Gemini and Codex show their probe error and hint. App check with `agent-desktop` on a fresh copy of `target/Goko.app` with a unique name, Goko window only, headless, no clicks that write or delete real data outside a throwaway bot.
Verify: each observation recorded here with its evidence (log lines, accessibility-tree lines, or window screenshots); failures reopen the task that owns the behavior. Limit: Gemini and Codex mode behavior cannot be verified here.
Progress: todo
Result: Real agents verified via `gokod` 0.3.0 and isolated throwaway bot homes. Native-window check blocked by `agent-desktop snapshot`: `PERM_DENIED` (macOS Accessibility; Screen Recording also denied). No visual claim from the view harness.

| Check | Observation |
|---|---|
| Model probes over `bot.agent.options` | Devin 170; Claude 3; OpenCode 11. |
| Chosen Devin model | Direct `session/set_config_option` reply changed `gpt-6-2-sol-medium` to `swe-2-flash-medium`; bot turn with that configured model finished without a configuration error. |
| Claude and OpenCode `ask` | Each emitted a `bot.permission.request` with kind `edit`; the owner rejected it, the turn finished, and neither created the marker file. |
| Devin `accept-edits` | Turn finished, created the marker file, and emitted no permission card. |
| `read-only` | Devin, Claude, and OpenCode each finished without creating the marker file. |
| Usage | Real `bot.chat.usage` received for all three; e.g. Claude Ask reported `15162` / `200000`, cost `0.1147225 USD`. The native header display is unverified. |
| Gemini and Codex | Gemini returned the missing API key and login hint. Codex exited with code `1` and returned a command/sign-in hint; its offered modes excluded `read-only`. |

## Files inspected, no change

- crates/bots/src/capability.rs — the capability allowlist lives in the daemon; the new request stays outside it by omission.
- crates/daemon/src/auth.rs — owner/capability handshake unaffected.
- crates/bots/src/home.rs — `write_agent_files` and the home layout are unchanged.
- crates/cli/src/main.rs, crates/cli/tests/bots_cli.rs — `gokoc` only passes `BotInfo` through; `ask` stays a valid value.
- apps/rune/src/settings.rs — calls `follow_agent_changes`; its call site does not change.
- apps/rune/src/picker.rs — `rune_kit::Combobox` helpers reused by Task 9.
- docs/llm/domains/gokod-daemon.md — versioning and transport context.

## Approval Gate

Status: approved

## Decision Log

- 2026-11-24 — D1 Program: follow Orca in four changes (this one first; Claude native, Codex app-server, bot-to-bot next) (user answer).
- 2026-11-24 — D2 Model and effort are owner-only (user answer).
- 2026-11-24 — D3 Permission modes: Orca's four plus `read-only` mapped to the agent's own read-only or plan mode (user answer).
- 2026-11-24 — D4 Launch spec command unless the Settings command was changed (user answer).
- 2026-11-24 — D5 Agents: the current five (user answer).
- 2026-11-24 — D6 Claude native in change 2 speaks stream-json from Rust, no Node (user answer).
- 2026-11-24 — D7 Delegation: the DeepSeek worker codes every task, including protocol, schema, and security ones, which AGENTS.md otherwise keeps with the orchestrator; the orchestrator writes design and plan, reviews every diff line by line, and owns docs and the final checks (user instruction).
- 2026-11-24 — D8 Base: Phase 1 synced from the release checkout's working copy and committed as `8b7f048` before this change (user answer).
- 2026-11-24 — D9 Codex ACP does not offer `read-only` until change 3; a saved Codex `read-only` bot fails before prompting rather than changing its mode (user answer; Tasks 4, 5, 7, 9 and 10).
