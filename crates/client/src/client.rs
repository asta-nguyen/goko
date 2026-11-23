//! A one-connection client: hello, then one request/response at a time.

use protocol::frame::{self, Frame, FrameKind};
use protocol::message::{Hello, HelloOk, Request, Response, ResponseOutcome};
use protocol::PROTOCOL_VERSION;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct Client {
    stream: crate::transport::Stream,
    next_id: u64,
}

#[derive(Debug)]
pub struct ClientError(pub String);

impl std::fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ClientError {}

impl Client {
    pub async fn connect(home: &Path, token: &str) -> Result<Self, ClientError> {
        let mut stream = crate::transport::connect(home)
            .await
            .map_err(|error| ClientError(error.to_string()))?;
        write_control(
            &mut stream,
            &Hello {
                protocol_version: PROTOCOL_VERSION,
                token: token.to_owned(),
            },
        )
        .await?;
        let value = read_control(&mut stream).await?;
        let _: HelloOk =
            serde_json::from_value(value).map_err(|error| ClientError(error.to_string()))?;
        Ok(Self { stream, next_id: 1 })
    }

    pub async fn call(&mut self, request: Request) -> Result<serde_json::Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        write_control(&mut self.stream, &request).await?;
        loop {
            let value = read_control(&mut self.stream).await?;
            if value.get("id").and_then(|id| id.as_u64()) != Some(id) {
                // An event on the same connection; the CLI has none.
                continue;
            }
            let response: Response =
                serde_json::from_value(value).map_err(|error| ClientError(error.to_string()))?;
            return match response.outcome {
                ResponseOutcome::Result { result } => Ok(result),
                ResponseOutcome::Error { error } => Err(ClientError(error.message)),
            };
        }
    }
}

async fn write_control(
    stream: &mut crate::transport::Stream,
    value: &impl serde::Serialize,
) -> Result<(), ClientError> {
    let payload = serde_json::to_vec(value).map_err(|error| ClientError(error.to_string()))?;
    let frame = frame::encode(&Frame {
        kind: FrameKind::Control,
        payload,
    })
    .map_err(|error| ClientError(error.to_string()))?;
    stream
        .write_all(&frame)
        .await
        .map_err(|error| ClientError(error.to_string()))
}

async fn read_control(
    stream: &mut crate::transport::Stream,
) -> Result<serde_json::Value, ClientError> {
    let mut header = [0_u8; 5];
    stream
        .read_exact(&mut header)
        .await
        .map_err(|error| ClientError(error.to_string()))?;
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let kind = FrameKind::try_from(header[4]).map_err(|error| ClientError(error.to_string()))?;
    if kind != FrameKind::Control {
        return Err(ClientError("the daemon sent a non-control frame".into()));
    }
    let mut payload = vec![0_u8; length];
    stream
        .read_exact(&mut payload)
        .await
        .map_err(|error| ClientError(error.to_string()))?;
    serde_json::from_slice(&payload).map_err(|error| ClientError(error.to_string()))
}
