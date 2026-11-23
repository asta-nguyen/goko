//! The transport name shared by the daemon, the app, and `gokoc`.

use std::path::Path;

/// The pipe name a `GOKO_HOME` maps to: `\\.\pipe\goko-<16 hex>`.
pub fn pipe_name(home: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in home.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!(r"\\.\pipe\goko-{hash:016x}")
}
