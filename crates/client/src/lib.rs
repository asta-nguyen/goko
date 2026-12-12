//! The transport and request/response client shared by the app and `gokoc`.

pub mod client;
pub mod transport;

pub use client::{Client, ClientError};
