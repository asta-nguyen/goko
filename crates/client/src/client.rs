//! A minimal request/response client for `gokoc`: one connection, the
//! capability handshake, and one request at a time.

use crate::transport::{self, Stream};
use protocol::frame::{self, Frame, FrameKind, MAX_FRAME_PAYLOAD};
use protocol::message::{Hello, HelloOk, Request, Response, ResponseOutcome};
use protocol::PROTOCOL_VERSION;
use serde::Serialize;
use serde_json::Value;
use std::fmt;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

/// A daemon or domain error, or a transport failure.
#[derive(Clone, Debug)]
pub struct ClientError {
    pub message: String,
    pub hint: Option<String>,
}

impl ClientError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientError {}

pub struct Client {
    reader: BufReader<ReadHalf<Stream>>,
    writer: WriteHalf<Stream>,
    next_id: u64,
}

impl Client {
    /// Connect to the daemon in `home`, present `token` (a run-scoped
    /// capability), and complete the handshake.
    pub async fn connect(home: &Path, token: &str) -> Result<Self, ClientError> {
        let stream = transport::connect(home)
            .await
            .map_err(|error| ClientError::new(format!("cannot reach gokod: {error}")))?;
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        write_control(
            &mut writer,
            &Hello {
                protocol_version: PROTOCOL_VERSION,
                token: token.to_owned(),
            },
        )
        .await?;
        let frame = read_frame(&mut reader).await?;
        let payload = frame.payload;
        if let Ok(hello) = serde_json::from_slice::<HelloOk>(&payload) {
            let _ = hello;
            return Ok(Self {
                reader,
                writer,
                next_id: 1,
            });
        }
        match serde_json::from_slice::<Response>(&payload) {
            Ok(Response {
                outcome: ResponseOutcome::Error { error },
                ..
            }) => Err(ClientError {
                message: error.message,
                hint: error.hint,
            }),
            _ => Err(ClientError::new(
                "the daemon's handshake reply was not understood",
            )),
        }
    }

    /// Send one request and return its `result`, or the daemon's error.
    pub async fn call(&mut self, build: impl FnOnce(u64) -> Request) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let request = build(id);
        write_control(&mut self.writer, &request).await?;
        loop {
            let frame = read_frame(&mut self.reader).await?;
            if frame.kind != FrameKind::Control {
                continue;
            }
            let Ok(response) = serde_json::from_slice::<Response>(&frame.payload) else {
                // An event; a bot turn does not subscribe, but skip it safely.
                continue;
            };
            if response.id != id {
                continue;
            }
            return match response.outcome {
                ResponseOutcome::Result { result } => Ok(result),
                ResponseOutcome::Error { error } => Err(ClientError {
                    message: error.message,
                    hint: error.hint,
                }),
            };
        }
    }
}

async fn write_control(
    writer: &mut WriteHalf<Stream>,
    message: &impl Serialize,
) -> Result<(), ClientError> {
    let payload = serde_json::to_vec(message)
        .map_err(|error| ClientError::new(format!("cannot encode the request: {error}")))?;
    let bytes = frame::encode(&Frame {
        kind: FrameKind::Control,
        payload,
    })
    .map_err(|error| ClientError::new(format!("cannot encode the request: {error}")))?;
    writer
        .write_all(&bytes)
        .await
        .map_err(|error| ClientError::new(format!("cannot write to gokod: {error}")))
}

async fn read_frame(reader: &mut (impl AsyncReadExt + Unpin)) -> Result<Frame, ClientError> {
    let mut header = [0_u8; 5];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|error| ClientError::new(format!("gokod closed the connection: {error}")))?;
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if length > MAX_FRAME_PAYLOAD {
        return Err(ClientError::new("the daemon sent an oversized frame"));
    }
    let kind = FrameKind::try_from(header[4])
        .map_err(|_| ClientError::new("the daemon sent an unknown frame kind"))?;
    let mut payload = vec![0_u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|error| ClientError::new(format!("gokod closed the connection: {error}")))?;
    Ok(Frame { kind, payload })
}
