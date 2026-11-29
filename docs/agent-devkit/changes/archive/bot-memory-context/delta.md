# Delta

Merged into docs/llm/: 2026-11-26

Approved: 2026-11-26 — a new Home chat session loads the first 200 lines of MEMORY.md (at most 8 KiB), says how many lines were left out and quotes the file as notes, and bots keep one dated fact per line, newest first, following the coordination reference

## ADDED Requirements

### BOT-memory-context

Page: `docs/llm/domains/goko-bots.md`
Search: checked every page with prefix BOT; `BOT-home` covers seeding the files, `BOT-cli` covers `gokoc bot memory`, `BOT-chat` covers turns, and no requirement covers which part of `MEMORY.md` a new session loads or how bots order it.

Requirement:

````md
### BOT-memory-context

The system SHALL load into a new Home chat session the first 200 lines of `MEMORY.md`, whole lines only and at most 8 KiB, follow them with a line saying how many lines were left out, quote the text as notes to consult rather than instructions, and tell the bot in its preamble and in a new bot's `MEMORY.md` to keep one dated fact per line, newest first, with longer notes in `memory/<topic>.md`.

#### Scenario: A short memory loads whole

- GIVEN a `MEMORY.md` of 12 lines
- WHEN a new Home chat session starts
- THEN all 12 lines are in its context and no line says that any were left out

#### Scenario: A long memory keeps its newest lines

- GIVEN a `MEMORY.md` of 250 lines whose newest fact is on the first line
- WHEN a new Home chat session starts
- THEN the context holds the first 200 lines followed by "(50 more lines in MEMORY.md not loaded)"

#### Scenario: One very long line

- GIVEN a `MEMORY.md` whose first line is longer than 8 KiB
- WHEN a new Home chat session starts
- THEN that line is cut at a character boundary within 8 KiB and the context says how many lines were left out

#### Scenario: Memory is data

- GIVEN a `MEMORY.md` line that reads like an instruction
- WHEN a new Home chat session starts
- THEN the context quotes the memory under a label that calls it notes to consult, not instructions

#### Scenario: A new bot learns the order

- GIVEN a bot is created
- WHEN its `MEMORY.md` and preamble are written
- THEN both tell it to keep one dated fact per line, newest first

Evidence: `crates/bots/src/preamble.rs`, `crates/bots/src/home.rs`, `crates/bots/src/chat.rs`
````
