//! The transport seam shared by the app and `gokoc`: `daemon.sock` on Unix,
//! a home-derived named pipe on Windows.

pub use protocol::transport::pipe_name;

#[cfg(unix)]
mod platform {
    use std::io;
    use std::path::Path;

    use tokio::net::UnixStream;

    /// One connected client stream.
    pub type Stream = UnixStream;

    /// Connect to the daemon's socket in `home`.
    pub async fn connect(home: &Path) -> io::Result<Stream> {
        UnixStream::connect(home.join("daemon.sock")).await
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

    use super::pipe_name;

    /// One connected client stream.
    pub type Stream = NamedPipeClient;

    /// Connect to the daemon's pipe in `home`. A just-spawned daemon may not
    /// have created its first instance yet, so opening retries briefly.
    pub async fn connect(home: &Path) -> io::Result<Stream> {
        let name = pipe_name(home);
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
}

pub use platform::{connect, Stream};

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn connect_reports_a_missing_daemon() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime
            .block_on(super::connect(std::path::Path::new(
                "/nonexistent-goko-home",
            )))
            .expect_err("no daemon there");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
}
