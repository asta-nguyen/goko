# Bot-to-bot requests decisions

### D1 — A capability that works in every turn of a session

Question: The chat runtime issues a new capability for every turn but passes it to the agent only when the ACP process starts. A live session is reused for later turns, so from the second turn on the agent still holds the first turn's token, which stops working 60 seconds after that turn ends. `gokoc`, and so `gokoc bot send`, fails in every later turn of a session. How should it be fixed?
Decision: One token per ACP session. It is issued when the agent process starts; each new turn of that session re-arms it with the new turn id; it is refused between turns once the 60-second grace has passed; it is forgotten when the session closes (idle close, restart, delete, daemon shutdown, or a dead process).
Impact: `BOT-capability` (delta replacement rewritten); design "### Capability across turns"; new Task 10 in `tasks.md` (runs before Task 9); `crates/bots/src/capability.rs` and `crates/bots/src/chat.rs`.
Confirmed by user: 2026-11-24
