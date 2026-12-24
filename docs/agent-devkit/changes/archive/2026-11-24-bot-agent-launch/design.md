# Bot agent launch: launch specs, model and effort, permission modes

## Goal

A bot starts its agent from a per-agent launch spec, runs on the model and reasoning effort its owner chose, and has its permission mode enforced by the agent's own mode as well as by the daemon. The chat shows the session's context use and cost.

This is change 1 of four that bring Goko's bots to Orca's architecture (Orca 1.4.214 in `goko-ref/orca`). It builds on Phase 1 ([Goko Bots](../2026-11-23-goko-bots/design.md)), which is unreleased: `gokod` 0.2.0 never shipped (the last release, v0.4.0, carries `gokod` 0.1.4).

| Change | Delivers |
|---|---|
| 1 (this) | ACP launch specs for the five agents, model and effort, Orca's permission modes plus read-only, usage display |
| 2 | Claude through the `claude` CLI's stream-json protocol, spoken from Rust |
| 3 | Codex through `codex app-server` |
| 4 | Bot-to-bot requests (`question`, `handoff`, `status`) |

Decisions confirmed by the user on 2026-11-24:

- Follow Orca: ACP with per-agent launch specs, and native transports for Claude and Codex in changes 2 and 3.
- Only the owner chooses a bot's model and effort; a bot cannot change them.
- Permission modes are Orca's four (`ask`, `accept-edits`, `auto`, `full-access`) plus `read-only`, mapped to the agent's own read-only or plan mode. Each agent offers only the modes it can enforce.
- A bot launches with its agent's launch spec, unless the owner changed that agent's command in Settings; then the Settings command is used.
- The five agents stay: Devin, OpenCode, Claude, Codex, Gemini.

Facts observed on this machine on 2026-11-24 (ACP `initialize`, `session/new`, `session/set_config_option`, and a prompt asking the agent to write a file):

- Devin (`devin acp --process-model in-process`), Claude (`@zed-industries/claude-agent-acp`), and OpenCode 1.19.5 (`opencode acp`) return `configOptions` from `session/new`: a `model` option (170, 4, and 10 values), a `mode` option, and for Devin a `thought_level` option. `session/set_config_option` changed model and mode on all three.
- Devin `ask` neither wrote the file nor asked; `accept-edits` wrote it without asking; `plan` asked only to leave plan mode. Every Devin ACP session starts in `accept-edits`, with or without `DEVIN_PERMISSION_MODE=auto`.
- Claude `default` sent a permission request of kind `edit`; `plan` sent one of kind `switch_mode`.
- OpenCode `build` wrote the file without asking. With `OPENCODE_PERMISSION={"edit":"ask","bash":"ask","webfetch":"ask"}` it sent a permission request of kind `edit` instead.
- Devin, Claude, and OpenCode send `usage_update` (`used`, `size`; Claude and OpenCode add `cost`).
- Devin advertises `sessionCapabilities.delete`; none of the others do.
- Gemini's `session/new` failed (no API key here). `codex-acp` exits at start because `~/.codex/config.toml` line 11 does not parse. Neither agent's behavior below is verified on this machine.

## Scope

**In**

- A launch spec per agent: default program, arguments, and environment; how each permission mode is applied; the modes the agent offers; its default mode.
- `bot.agent.options`: the daemon starts the agent once, reads its models, efforts, and modes, and returns them to the create and edit dialogs.
- A bot's `model` and `effort`, applied with `session/set_config_option` before each prompt when they differ from the session's values.
- Permission modes `ask`, `accept-edits`, `auto`, `full-access`, `read-only`, applied to the agent and backed by the daemon's answers to permission requests.
- Session usage (`usage_update`) as a `bot.chat.usage` event and on `bot.chat.open`, shown in the Bots header.
- The ACP code a later transport replaces lives in its own module of `crates/bots`, so change 2 adds a Claude module beside it. No transport trait is added until a second transport exists.
- `gokod` 0.3.0; the Bots segment requires it.

**Out**

- Claude's native transport and its `auto` mode (change 2); Codex's native transport and verified modes (change 3); bot-to-bot (change 4).
- A bot choosing or changing its own model or effort.
- Other configuration options (`model_config` such as Devin's `speed`; boolean options).
- Agents beyond the five.
- Token counts per turn (the ACP End-Turn Token Usage RFD is a draft).

## Behavior

### Launch specs

The bot runtime builds an agent's launch from its spec:

| Agent | Default launch | `ask` | `accept-edits` | `auto` | `full-access` | `read-only` | Default |
|---|---|---|---|---|---|---|---|
| Devin | `devin acp --process-model in-process` | not offered | mode `accept-edits` | mode `smart` | mode `bypass` | mode `ask` | `accept-edits` |
| Claude | `npx -y @zed-industries/claude-agent-acp` | mode `default` | mode `acceptEdits` | not offered until change 2 | mode `bypassPermissions` | mode `plan` | `ask` |
| OpenCode | `opencode acp`, env `OPENCODE_CLIENT=acp`, `OPENCODE_ENABLE_QUESTION_TOOL=false` | env `OPENCODE_PERMISSION={"edit":"ask","bash":"ask","webfetch":"ask"}` | env `OPENCODE_PERMISSION={"edit":"allow","bash":"ask","webfetch":"ask"}` | not offered | env `OPENCODE_PERMISSION={"edit":"allow","bash":"allow","webfetch":"allow"}` | mode `plan` and env `OPENCODE_PERMISSION={"edit":"deny","bash":"deny","webfetch":"allow"}` | `ask` |
| Gemini | `gemini --experimental-acp` | arg `--approval-mode default` | arg `--approval-mode auto_edit` | not offered | arg `--approval-mode yolo` | arg `--approval-mode plan` | `ask` |
| Codex | `npx -y @zed-industries/codex-acp` | daemon only | not offered | not offered | daemon only | not offered until change 3 | `ask` |

- "mode `x`" sets the session's configuration option whose `category` is `mode` to value `x`. "env" and "arg" are added when the process starts. "daemon only" applies nothing to the agent; the daemon's answers below still apply.
- `--process-model in-process` keeps Devin's tools in the agent process, so they inherit `GOKO_BOT_CAPABILITY` and the other bot variables (Orca uses the same flag for the same reason).
- Devin offers no `ask`: its own `ask` mode refuses writes without asking (observed above), which is `read-only`.
- The Gemini and Codex rows are not verified on this machine. Gemini's values are the documented `--approval-mode` choices of `gemini --help`.
- Codex does not offer `read-only`: the ACP adapter's permissions alone do not enforce it. A saved Codex `read-only` bot keeps its stored mode but cannot send a prompt until the owner explicitly changes it.

**Settings command.** A bot stores an empty agent command when its agent's Settings command equals that agent's built-in command; the runtime then uses the launch spec. Otherwise it stores the Settings command and uses it in place of the spec's program, arguments, and environment. Mode application (configuration option, env, or arg) and the bot's extra arguments still apply, in that order, after either command. When the owner edits or resets an agent's command in Settings, every bot on that agent follows (as in Phase 1), storing an empty command after a reset.

### Agent options

`bot.agent.options` takes an agent (id, label, command as above) and returns:

- `models` and `current_model`: the values of the `model` option and the agent's own default.
- `efforts` and `current_effort`: the values of the `thought_level` option, or none.
- `permission_modes`: the spec's offered modes, minus any "mode `x`" mode whose value the agent's `mode` option does not list; and `default_permission_mode`.
- `error` and `hint` when the agent could not be read; `permission_modes` is then the spec's full list, and `models` and `efforts` are empty.

The daemon starts the agent in a new empty temporary directory, without bot variables, runs `initialize` and `session/new`, reads `configOptions` (grouped values flattened in order), then sends `session/close` and `session/delete` where advertised, stops the process, and removes the directory. The whole exchange is bounded by 60 seconds. Results are cached in memory for 10 minutes per agent id and command; `refresh: true` skips the cache; concurrent requests for the same key share one probe. Daemon shutdown stops a running probe. Only the owner may send the request.

### Model and effort

- A bot stores `model` and `effort`; none means the agent's default. Create and edit send them; an update with an empty string clears one.
- Before each prompt, the runtime compares the bot's model, effort, and "mode `x`" permission value with the session's current values and sends `session/set_config_option` for each that differs. Current values come from the `session/new` or `session/load` response and later `config_option_update` updates. The option is found by `category` (`model`, `thought_level`, `mode`), not by id.
- A model or effort the agent no longer lists, an agent without that option, or a rejected `set_config_option` adds one `error` message to the chat ("<Agent> does not offer model <value>; the agent's default is used.") and the turn continues on the agent's value.

### Permission modes

What the agent is set to comes from the launch spec. What the daemon answers when the agent still sends `session/request_permission`:

| Mode | Daemon answer |
|---|---|
| `ask`, `accept-edits`, `auto` | A permission card; the owner's first answer wins (Phase 1 behavior) |
| `full-access` | The first `allow` option, without a card (Phase 1 `auto`) |
| `read-only` | The first `allow` option when the tool call's `kind` is `read`, `search`, `think`, or `fetch`; otherwise the first `reject` option, or cancel when there is none |

- A permission mode applied through a configuration option fails closed: when the agent does not list the value or rejects it, the turn ends with status `error` and the message "Could not set <Agent> to <mode>; nothing was sent." The prompt is not sent. `full-access` is exempt.
- The preamble's Permissions section describes the bot's mode in these terms.
- Phase 1 bots keep their behavior: `auto` becomes `full-access`; a Devin bot in `ask`, which ran in Devin's `accept-edits`, becomes `accept-edits`.

### Changes to a running bot

- Changing the agent, the command, the extra arguments, or a permission mode applied by env or arg (OpenCode, Gemini) needs a new agent process. An idle live session is closed when the update is saved; a running turn finishes first, and its session is closed when it ends. The next turn starts a new process and session.
- Changing the model, the effort, or a permission mode applied by configuration option takes effect at the next prompt in the same session.

### Usage

- The runtime keeps the latest `usage_update` per chat in memory: `used`, `size`, and an optional `cost` (`amount`, `currency`). It emits `bot.chat.usage` when it changes and returns it with `bot.chat.open`. A daemon restart forgets it until the agent reports again.
- The Bots header shows the bot's model name (or "Agent default"), its effort when set, and the usage as "53k / 262k context", adding " · $0.03" for a USD cost or " · 0.03 <currency>" otherwise.

### UI

- The create and edit dialogs request `bot.agent.options` for the selected agent and show:
  - Model: a searchable select (`rune_kit::Combobox`) with "Agent default (<current model name>)" first, then the agent's models.
  - Effort: the same, shown only when the agent offers efforts.
  - Permission mode: one button per offered mode, labelled Ask, Accept edits, Auto, Full access, Read only, with one line under the selected one:
    - Ask: "Asks you before edits and commands."
    - Accept edits: "Edits files without asking; asks before commands."
    - Auto: "The agent's own reviewer approves what it judges safe and asks you about the rest."
    - Full access: "Dangerous: everything is allowed without asking you." (danger color)
    - Read only: "The agent runs in its read-only mode, and the daemon refuses anything but reads, searches, and fetches."
  - While loading: "Loading models…". On error: the error, its hint, and Retry (`refresh: true`). A bot can be saved with "Agent default" while options are loading or failed.
- Choosing another agent requests its options and resets model and effort to "Agent default"; the permission mode becomes that agent's default when the current one is not offered.
- Extra arguments stay as an advanced field.
- The Bots segment is enabled for `gokod` 0.3.0 or newer; older daemons see "Bots need gokod 0.3.0 or newer".

## Edge cases

- An agent that returns no `configOptions` (an older adapter): the dialog hides Model and Effort and says "This agent does not report its models; use Extra arguments." Its "mode `x`" modes are not offered.
- Probe failures: not signed in (the ACP auth hint), Gemini without an API key, Codex with an unreadable config, or a first `npx` download past 60 seconds. The dialog shows the error and Retry; the bot can still be saved.
- A probe leaves a session in the agent's own history when the agent advertises neither `session/close` nor `session/delete`.
- Extra arguments that include `--model`: allowed; a chosen model is applied over it by `set_config_option`.
- Gemini rejects approval flags in the Settings command or extra arguments that would conflict with the bot's permission mode.
- The agent switches its own mode during a turn (`config_option_update`), for example after the owner allows Claude to leave plan mode: the new value is tracked, and the bot's mode is applied again before the next prompt.
- A `read-only` request without a `kind` (Devin's plan-mode exit) is rejected.
- `session/load` that returns no `configOptions`: discover option IDs by category in an unprompted session with the same launch, close/delete it where supported, and send every configured value to the loaded session. If a required mode still cannot be confirmed, do not prompt.
- A stored model, effort, or mode for an agent the bot no longer runs on (agent changed in the edit dialog): the dialog has already reset them; a stale value from another client follows the rules above.
- A daemon restart during a probe: the probe's process is killed with the daemon; nothing is stored.
- The delete of a bot whose probe is running: probes are keyed by agent, not by bot, and are unaffected.
- `gokod` 0.2.0 (a Phase 1 build) still running: the app disables Bots and asks for a newer daemon.
- An older app against `gokod` 0.3.0: new permission values fail to parse in its Bots view; its terminals are unaffected. No released app has a Bots view.

## Interfaces

### Protocol (`crates/protocol`)

- `bot::PermissionMode`: `Ask` (`ask`), `AcceptEdits` (`accept-edits`), `Auto` (`auto`), `FullAccess` (`full-access`), `ReadOnly` (`read-only`). Phase 1's `auto` meant `full-access`; no released client used it.
- `BotInfo`, `BotCreate`: add `model: Option<String>`, `effort: Option<String>`. `BotUpdate`: add the same; `Some("")` clears. `BotAgent.command` may be empty (use the launch spec).
- `BotChoice { value, name, description: Option<String> }`; `BotAgentOptions { agent_id, models: Vec<BotChoice>, current_model: Option<String>, efforts: Vec<BotChoice>, current_effort: Option<String>, permission_modes: Vec<PermissionMode>, default_permission_mode, error: Option<String>, hint: Option<String> }`.
- `BotUsage { used: u64, size: u64, cost: Option<BotCost { amount: f64, currency: String }> }`; `BotChat` adds `usage: Option<BotUsage>`.
- `Request::BotAgentOptions { id, agent: BotAgent, refresh: bool }` as `bot.agent.options`, owner only (absent from the capability allowlist).
- `Event::BotChatUsage { chat_id, usage }` as `bot.chat.usage`, delivered with the existing `bots` feature.

### ACP client (`crates/app-core/src/acp.rs`)

- `ConfigOption { id, name, category: Option<String>, current: String, values: Vec<ConfigValue { value, name, description }> }`, parsed from `configOptions`; `select` options only, groups flattened in order.
- `open_session` and `load_session` keep the response's options, readable from the `SessionHandle`.
- `SessionHandle::set_config_option(config_id, value) -> Result<Vec<ConfigOption>, AcpError>`, bounded by 10 seconds.
- `SessionHandle::delete()`: `session/delete` when `sessionCapabilities.delete` is advertised.
- `pub fn preset_command(agent_id) -> Option<&'static str>`: the built-in Settings command.
- Unchanged: the commit-message path and `initialize`'s empty `clientCapabilities`.

### Bots crate (`crates/bots`)

- `launch.rs`: the spec table above and the resolution of a bot into a process launch (program, arguments, environment) plus the configuration values to apply.
- `acp_driver.rs`: process start, option application, permission answers by mode, and translation of ACP updates (text, thought, tool call, tool update, `usage_update`, `config_option_update`, other) for the chat runtime. `chat.rs` keeps queueing, persistence, capabilities, and idle shutdown.
- `options.rs`: `bot.agent.options` probing, cache, and coalescing.
- `bot.db` migration 2 adds `permission` (`ask`, `accept-edits`, `auto`, `full-access`, `read-only`; default `ask`), `model`, and `effort` to `bots`; converts Phase 1 values (`auto` to `full-access`; Devin `ask` to `accept-edits`); and empties `agent_command` where it equals that agent's Phase 1 built-in command. `permission_mode` stays and is written with the nearest Phase 1 value (`full-access` as `auto`, `read-only` as `read-only`, others as `ask`) so the row keeps satisfying its check. No table is rebuilt.

### Daemon and app

- `crates/daemon`: dispatches `bot.agent.options`; version 0.3.0.
- `apps/rune`: `Daemon::supports_bots` checks 0.3.0; the dialog, Settings follow, and header as above.

## Verification

- `cargo test -p app-core acp`: options parsed from `session/new` and `session/load` (grouped values flattened; boolean and unknown types skipped); `set_config_option` returns the new values; a rejected value is an error; `session/delete` sent only when advertised. The fake ACP agent gains a configuration-options case.
- `cargo test -p protocol`: the new fields, request, event, and permission values round-trip.
- `cargo test -p bots`:
  - every spec row resolves to the program, arguments, environment, and configuration values in the table, with an empty and a Settings command;
  - migration 2 converts a Phase 1 database (`auto`, a Devin `ask` bot, built-in and custom commands);
  - the runtime sends `set_config_option` only for differing values, records the `error` message for an unlisted model, fails closed when a mode value is missing, answers `read-only` and `full-access` requests as specified, tracks `config_option_update`, emits `bot.chat.usage`, and restarts the process after a launch-class change;
  - the probe caches, refreshes, coalesces, times out, and cleans up its directory and process.
- `cargo test -p daemon --test bots_ipc`: `bot.agent.options` through a real `gokod` with the fake agent; a capability is refused.
- `cargo test -p goko-rune bots`: the dialog's model, effort, and mode controls from options, loading and error states, agent switch reset, the header's usage line, and the 0.3.0 gate.
- `cargo build --workspace`, `cargo fmt --all -- --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`.
- Manual check with real agents on this machine: Devin, Claude, and OpenCode list models; a chosen model is used; Claude and OpenCode `ask` show a permission card; Devin `accept-edits` writes without a card; `read-only` does not write; usage appears. Gemini and Codex show their probe error. App check with `agent-desktop` on a fresh `target/Goko.app` copy, Goko window only, headless.
- Limit: Gemini's and Codex's mode behavior and model lists cannot be verified on this machine.

## Related context

- [Goko bots](../../../../llm/domains/goko-bots.md) — the Phase 1 requirements this change modifies.
- [Gokod daemon](../../../../llm/domains/gokod-daemon.md) — transport, auth, and versioning.
