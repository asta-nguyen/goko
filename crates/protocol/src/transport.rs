//! The transport seam shared by the daemon, the app, and `gokoc`: a Unix
//! socket on Unix, a home-derived named pipe on Windows.

use std::path::Path;

/// The pipe name a `GOKO_HOME` maps to: `\\.\pipe\goko-<16 hex>`.
///
/// FNV-1a over the home path's lossy bytes — a stable, dependency-free hash
/// both binaries can compute; collisions only merge two homes into one pipe,
/// which the token auth still rejects.
pub fn pipe_name(home: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in home.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(r"\\.\pipe\goko-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::pipe_name;
    use std::path::Path;

    #[test]
    fn pipe_name_is_stable_and_home_derived() {
        let home = Path::new(r"C:\Users\me\AppData\Local\Goko");
        assert_eq!(
            pipe_name(home),
            pipe_name(Path::new(r"C:\Users\me\AppData\Local\Goko"))
        );
        assert!(pipe_name(home).starts_with(r"\\.\pipe\goko-"));
        assert_ne!(pipe_name(home), pipe_name(Path::new("C:/other")));
    }
}
