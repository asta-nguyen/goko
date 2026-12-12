//! The app's transport seam, shared with `gokoc`: `daemon.sock` on Unix, a
//! home-derived named pipe on Windows. Framing and auth are unchanged.

pub use goko_client::transport::{Stream, connect};

#[cfg(test)]
mod tests {
    #[cfg(unix)]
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
