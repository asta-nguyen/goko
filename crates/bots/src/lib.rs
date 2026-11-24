//! Daemon-owned bots: the `bot.db` store, bot homes, the ACP chat runtime,
//! capability auth, items, and the `BotService` the daemon dispatches to.

pub mod capability;
pub mod chat;
pub mod error;
pub mod home;
pub mod item;
pub mod preamble;
pub mod schema;
pub mod service;
pub mod store;
