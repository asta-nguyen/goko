//! Daemon-owned bots: the `bot.db` store, bot homes, the ACP chat runtime,
//! capability auth, items, and the `BotService` the daemon dispatches to.

mod acp_driver;
pub mod capability;
pub mod chat;
pub mod error;
pub mod home;
pub mod item;
mod launch;
mod options;
pub mod preamble;
mod project_runs;
mod project_skills;
pub mod request;
pub mod schema;
pub mod service;
pub mod store;
mod team_chat;
mod team_checks;
mod team_dispatch;
mod team_presets;
mod team_runs;
mod team_tasks;
mod team_workers;
