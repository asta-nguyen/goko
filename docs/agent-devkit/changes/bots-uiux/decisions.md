# Decisions

### D1 — Merge BOT-ui while bot-agent-launch is open

Question: The open change `2026-11-24-bot-agent-launch` also targets `BOT-ui` in its `delta.md`; merge this delta now or wait until that change is archived?
Decision: Merge now. That change's `BOT-ui` replacement is already in the wiki and is this delta's baseline, so nothing it wrote is overwritten.
Impact: `docs/llm/domains/goko-bots.md` `BOT-ui`; `bot-agent-launch`'s delta stays as history of the earlier step.
Confirmed by user: 2026-11-25

### D2 — Generated bot avatars

Question: Give each bot an avatar distinct from the agent provider's icon?
Decision: Show a generated avatar using the first character of the bot name and a stable color in the sidebar, header, and Chat.
Impact: `BOT-ui`; no avatar settings, stored data, or daemon changes.
Confirmed by user: 2026-11-25
