//! `daemon.sock` on Unix, the home-derived named pipe on Windows.

use std::io;
use std::path::Path;

#[cfg(unix)]
pub type Stream = tokio::net::UnixStream;

#[cfg(windows)]
pub type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
pub async fn connect(home: &Path) -> io::Result<Stream> {
    tokio::net::UnixStream::connect(home.join("daemon.sock")).await
}

#[cfg(windows)]
pub async fn connect(home: &Path) -> io::Result<Stream> {
    use std::time::{Duration, Instant};
    use tokio::net::windows::named_pipe::ClientOptions;

    let name = protocol::transport::pipe_name(home);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match ClientOptions::new().open(&name) {
            Ok(client) => return Ok(client),
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => return Err(error),
        }
    }
}
