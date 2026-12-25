//! Whether a Claude Code account's sign-in still works.
//!
//! `claude auth status` cannot tell: it reads the same credentials and
//! reports a sign-in whose tokens have lapsed as signed in. What Claude Code
//! does leave behind is the mark of a refused renewal. When it starts with a
//! lapsed access token and the provider refuses the refresh token (it
//! expired, was revoked, or another copy of the same login used it first),
//! it keeps the credentials entry but blanks both tokens and the expiry.
//! That entry, or a sign-in with no refresh token whose access token has
//! lapsed, is an expired login. A token that lapsed while Claude Code was
//! not running is not: Claude Code renews it at its next start.
//!
//! The credentials are `<config>/.credentials.json` on Linux and Windows and
//! a login Keychain item on macOS ([`keychain_service`]). Only whether each
//! token is there and when the access token lapses are looked at: no token
//! is kept, logged or sent anywhere, and nothing is renewed.

use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The Keychain item Claude Code keeps its default sign-in under on macOS.
pub const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

/// What the credentials say about renewing the sign-in. Never a token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Tokens {
    access: bool,
    refresh: bool,
    /// When the access token lapses, unix milliseconds; 0 when unknown.
    expires_ms: i64,
}

impl Tokens {
    fn expired(self, now_ms: i64) -> bool {
        !self.refresh && (!self.access || (self.expires_ms > 0 && self.expires_ms <= now_ms))
    }
}

/// The `claudeAiOauth` entry's tokens, or `None` when the credentials hold
/// no Claude sign-in at all (that reads as signed out, not expired).
fn tokens_of(stored: &Value) -> Option<Tokens> {
    let oauth = stored.get("claudeAiOauth").filter(|v| v.is_object())?;
    let present = |key: &str| {
        oauth
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|token| !token.trim().is_empty())
    };
    Some(Tokens {
        access: present("accessToken"),
        refresh: present("refreshToken"),
        expires_ms: oauth.get("expiresAt").and_then(Value::as_i64).unwrap_or(0),
    })
}

type FileCache = HashMap<PathBuf, (SystemTime, Option<Tokens>)>;
static FILES: Mutex<Option<FileCache>> = Mutex::new(None);

/// Whether the sign-in of the Claude Code config folder `dir` has stopped
/// working, at `now_ms` (unix milliseconds). `is_default` is the Default
/// account, whose macOS Keychain item has the plain name when
/// `CLAUDE_CONFIG_DIR` is not set.
pub fn login_expired(dir: &Path, is_default: bool, now_ms: i64) -> bool {
    let path = dir.join(".credentials.json");
    match fs::metadata(&path).and_then(|meta| meta.modified()) {
        Ok(modified) => file_tokens(&path, modified).is_some_and(|t| t.expired(now_ms)),
        Err(_) => keychain_tokens(dir, is_default).is_some_and(|t| t.expired(now_ms)),
    }
}

/// The credentials file's tokens, cached until it changes: the accounts view
/// is rebuilt every few seconds.
fn file_tokens(path: &Path, modified: SystemTime) -> Option<Tokens> {
    let mut cache = FILES.lock().unwrap_or_else(|lock| lock.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((at, tokens)) = cache.get(path) {
        if *at == modified {
            return *tokens;
        }
    }
    let tokens = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .as_ref()
        .and_then(tokens_of);
    cache.insert(path.to_owned(), (modified, tokens));
    tokens
}

/// The Keychain item Claude Code stores a folder's sign-in under on macOS:
/// the plain name for `~/.claude` reached without `CLAUDE_CONFIG_DIR`
/// (`plain`), and for any folder `CLAUDE_CONFIG_DIR` names — every named
/// account — the name plus `-` and the first 8 hex digits of the SHA-256 of
/// that folder path, so each account keeps its own sign-in.
pub fn keychain_service(dir: &Path, plain: bool) -> String {
    if plain {
        return KEYCHAIN_SERVICE.to_string();
    }
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(dir.to_string_lossy().as_bytes());
    let hex: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{KEYCHAIN_SERVICE}-{hex}")
}

#[cfg(not(target_os = "macos"))]
fn keychain_tokens(_dir: &Path, _is_default: bool) -> Option<Tokens> {
    None
}

/// The Keychain item's tokens on macOS. Reading it runs `security`, so the
/// answer is kept for a minute, and dropped at once when the profile beside
/// it changes (a sign-in rewrites it).
#[cfg(target_os = "macos")]
fn keychain_tokens(dir: &Path, is_default: bool) -> Option<Tokens> {
    use crate::usage_collect::{Outside, System};
    use std::time::{Duration, Instant};
    const KEEP: Duration = Duration::from_secs(60);
    type KeychainCache = HashMap<PathBuf, (Instant, Option<SystemTime>, Option<Tokens>)>;
    static KEYCHAIN: Mutex<Option<KeychainCache>> = Mutex::new(None);

    let profile = crate::claude_profile::profile_path_from_env(dir);
    let profile_at = fs::metadata(&profile).and_then(|meta| meta.modified()).ok();
    {
        let mut cache = KEYCHAIN.lock().unwrap_or_else(|lock| lock.into_inner());
        let cache = cache.get_or_insert_with(HashMap::new);
        if let Some((asked, at, tokens)) = cache.get(dir) {
            if asked.elapsed() < KEEP && *at == profile_at {
                return *tokens;
            }
        }
    }
    let plain =
        is_default && std::env::var_os("CLAUDE_CONFIG_DIR").is_none_or(|value| value.is_empty());
    let service = keychain_service(dir, plain);
    let tokens = System
        .run("security", &["find-generic-password", "-s", &service, "-w"])
        .and_then(|found| serde_json::from_str::<Value>(&found).ok())
        .as_ref()
        .and_then(tokens_of);
    let mut cache = KEYCHAIN.lock().unwrap_or_else(|lock| lock.into_inner());
    cache
        .get_or_insert_with(HashMap::new)
        .insert(dir.to_owned(), (Instant::now(), profile_at, tokens));
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    fn write(dir: &Path, value: Value) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let path = dir.join(".credentials.json");
        fs::write(&path, value.to_string()).unwrap();
        // A time of its own, so the cache never hands back the last answer.
        let later = SystemTime::now()
            + std::time::Duration::from_secs(NEXT.fetch_add(1, Ordering::Relaxed));
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(later).unwrap();
    }

    #[test]
    fn a_renewal_claude_code_was_refused_reads_as_expired() {
        let dir = TempDir::new("claude-login-refused");
        // What Claude Code writes after the provider refuses the refresh.
        write(
            dir.path(),
            json!({"claudeAiOauth": {"accessToken": "", "refreshToken": "", "expiresAt": 0,
                "scopes": ["user:inference"], "subscriptionType": "max"}}),
        );
        assert!(login_expired(dir.path(), false, NOW));
    }

    #[test]
    fn a_lapsed_access_token_with_a_refresh_token_is_still_signed_in() {
        let dir = TempDir::new("claude-login-renewable");
        write(
            dir.path(),
            json!({"claudeAiOauth": {"accessToken": "a", "refreshToken": "r",
                "expiresAt": NOW - 3_600_000}}),
        );
        assert!(!login_expired(dir.path(), false, NOW));
        write(
            dir.path(),
            json!({"claudeAiOauth": {"accessToken": "a", "refreshToken": "r",
                "expiresAt": NOW + 3_600_000}}),
        );
        assert!(!login_expired(dir.path(), false, NOW));
    }

    #[test]
    fn without_a_refresh_token_the_login_ends_with_its_access_token() {
        let dir = TempDir::new("claude-login-no-refresh");
        write(
            dir.path(),
            json!({"claudeAiOauth": {"accessToken": "a", "refreshToken": null,
                "expiresAt": NOW + 1_000}}),
        );
        assert!(!login_expired(dir.path(), false, NOW));
        assert!(login_expired(dir.path(), false, NOW + 1_000));
    }

    #[test]
    fn no_claude_sign_in_or_no_file_is_not_expired() {
        let dir = TempDir::new("claude-login-none");
        assert!(!login_expired(dir.path(), false, NOW));
        write(dir.path(), json!({"mcpOAuth": {}}));
        assert!(!login_expired(dir.path(), false, NOW));
        fs::write(dir.path().join(".credentials.json"), "not json").unwrap();
        assert!(!login_expired(dir.path(), true, NOW));
    }

    #[test]
    fn keychain_names_match_claude_code() {
        assert_eq!(
            keychain_service(Path::new("/Users/me/.claude"), true),
            "Claude Code-credentials"
        );
        let named = keychain_service(Path::new("/Users/me/.claude-work"), false);
        assert!(named.starts_with("Claude Code-credentials-"));
        assert_eq!(named.len(), "Claude Code-credentials-".len() + 8);
    }
}
