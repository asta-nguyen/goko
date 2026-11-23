//! A bot failure that the daemon turns into a protocol error.

use protocol::message::ErrorCode;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BotErrorKind {
    InvalidArgument,
    NotFound,
    Conflict,
    Storage,
    Unavailable,
    Internal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BotError {
    pub kind: BotErrorKind,
    pub message: String,
    pub hint: Option<String>,
}

impl BotError {
    pub fn new(kind: BotErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::InvalidArgument, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::NotFound, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::Conflict, message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::Storage, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::Unavailable, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(BotErrorKind::Internal, message)
    }

    pub fn code(&self) -> ErrorCode {
        match self.kind {
            BotErrorKind::InvalidArgument | BotErrorKind::Conflict => ErrorCode::InvalidArgument,
            BotErrorKind::NotFound => ErrorCode::NotFound,
            BotErrorKind::Storage | BotErrorKind::Unavailable | BotErrorKind::Internal => {
                ErrorCode::Internal
            }
        }
    }
}

impl fmt::Display for BotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BotError {}

impl From<rusqlite::Error> for BotError {
    fn from(error: rusqlite::Error) -> Self {
        Self::storage(format!("bot.db: {error}"))
    }
}

impl From<std::io::Error> for BotError {
    fn from(error: std::io::Error) -> Self {
        Self::storage(format!("bot files: {error}"))
    }
}
