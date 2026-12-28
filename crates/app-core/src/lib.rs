//! The Tauri-free application core shared by the desktop app and native shells:
//! the error type, the `goko.db` store, file/Git inspection and writes, agent
//! and ACP support, GOKO_HOME resolution, and registered-project validation.

pub mod accounts;
pub mod acp;
pub mod activity;
pub mod agents;
pub mod claude_login;
pub mod claude_profile;
pub mod code_index;
pub mod codex_profile;
pub mod error;
pub mod git_view;
pub mod git_write;
pub mod handoff;
pub mod home;
pub mod lsp;
pub mod opencode;
pub mod platform;
pub mod project_scan;
pub mod project_search;
pub mod projects;
pub mod session_debug;
pub mod store;
pub mod subagents;
#[doc(hidden)]
pub mod test_support;
pub mod text_search;
pub mod usage;
pub mod usage_collect;
pub mod usage_records;
pub mod worktrees;
