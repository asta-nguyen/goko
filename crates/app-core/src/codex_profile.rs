//! Who a Codex account is signed in as, read from its own `auth.json`.
//!
//! Codex keeps the sign-in in `<CODEX_HOME>/auth.json`: either an API key or
//! ChatGPT tokens whose `id_token` (a JWT) carries the account's e-mail. Only
//! that e-mail is taken, by decoding the token's payload locally; no token is
//! verified, kept, logged or sent anywhere. When `config.toml` asks Codex to
//! keep the sign-in in the OS keyring instead, the file says nothing, so the
//! sign-in reads as unknown rather than signed out.
//!
//! Whether the sign-in still works is read the same way, from what Codex
//! leaves behind ([`login_expired`]): Codex renews its access token before
//! it lapses whenever it runs, and a refused renewal changes nothing on disk.

use base64::Engine;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// What Goko can tell about a Codex account's sign-in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexLogin {
    /// Signed in with ChatGPT as this e-mail.
    Email(String),
    /// Signed in with an API key.
    ApiKey,
    /// No sign-in in the file Codex reads.
    SignedOut,
    /// The sign-in lives where Goko does not look (the OS keyring), or the
    /// file names a sign-in without an e-mail.
    Unknown,
}

impl CodexLogin {
    /// The text the account rows show, or `None` when Goko cannot tell.
    pub fn label(&self) -> Option<String> {
        match self {
            CodexLogin::Email(email) => Some(email.clone()),
            CodexLogin::ApiKey => Some("API key".to_string()),
            CodexLogin::SignedOut => Some("not signed in".to_string()),
            CodexLogin::Unknown => None,
        }
    }
}

/// When a ChatGPT sign-in's access token lapses, and whether Codex holds a
/// refresh token to renew it with. Read from `auth.json`; no token is kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Renewal {
    /// The access token's `exp` claim, in unix seconds.
    access_expires: i64,
    renewable: bool,
}

#[derive(Clone)]
struct Read {
    login: CodexLogin,
    renewal: Option<Renewal>,
}

type Cache = HashMap<PathBuf, (Option<SystemTime>, Option<SystemTime>, Read)>;
static LOGINS: Mutex<Option<Cache>> = Mutex::new(None);

/// The sign-in of the Codex home `dir`, cached until `auth.json` or
/// `config.toml` changes (the accounts view is rebuilt every few seconds).
pub fn login(dir: &Path) -> CodexLogin {
    cached(dir).login
}

/// How long after a lapsed access token a rollout write proves that Codex
/// ran and could not renew it: Codex renews before the token lapses, so a
/// minute covers clocks and a write already under way.
const RENEWAL_GRACE_SECS: i64 = 60;

/// Whether the ChatGPT sign-in of the Codex home `dir` has stopped working,
/// at `now` (unix seconds): its access token lapsed and either there is no
/// refresh token to renew it with, or Codex wrote a rollout after it lapsed
/// and still holds the lapsed token, so the renewal was refused (expired,
/// revoked, or used up by another copy of the same login). A token that
/// lapsed while Codex was not running is not expired: Codex renews it at
/// its next start. An API key, a keyring sign-in and no sign-in are never
/// expired.
pub fn login_expired(dir: &Path, now: i64) -> bool {
    let read = cached(dir);
    let Some(renewal) = read.renewal.filter(|_| read.login != CodexLogin::ApiKey) else {
        return false;
    };
    if renewal.access_expires > now {
        return false;
    }
    if !renewal.renewable {
        return true;
    }
    crate::activity::last_rollout_write(dir)
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|at| at.as_secs() as i64 > renewal.access_expires + RENEWAL_GRACE_SECS)
}

fn cached(dir: &Path) -> Read {
    let modified = |name: &str| fs::metadata(dir.join(name)).and_then(|m| m.modified()).ok();
    let (auth_at, config_at) = (modified("auth.json"), modified("config.toml"));
    let mut cache = LOGINS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((auth, config, read)) = cache.get(dir) {
        if *auth == auth_at && *config == config_at {
            return read.clone();
        }
    }
    let auth = read_auth(dir);
    let read = Read {
        login: login_of(dir, auth.as_ref()),
        renewal: auth.as_ref().and_then(renewal_of),
    };
    cache.insert(dir.to_owned(), (auth_at, config_at, read.clone()));
    read
}

fn read_auth(dir: &Path) -> Option<Value> {
    fs::read_to_string(dir.join("auth.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
}

/// The access token's lapse and the refresh token's presence, for a ChatGPT
/// sign-in whose access token names when it lapses.
fn renewal_of(auth: &Value) -> Option<Renewal> {
    let tokens = auth.get("tokens").filter(|tokens| tokens.is_object())?;
    let access_expires = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .and_then(|token| jwt_claim(token, "exp"))
        .and_then(|exp| exp.as_i64())?;
    let renewable = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.trim().is_empty());
    Some(Renewal {
        access_expires,
        renewable,
    })
}

#[cfg(test)]
fn read_login(dir: &Path) -> CodexLogin {
    login_of(dir, read_auth(dir).as_ref())
}

fn login_of(dir: &Path, auth: Option<&Value>) -> CodexLogin {
    let Some(auth) = auth else {
        return if uses_keyring(dir) {
            CodexLogin::Unknown
        } else {
            CodexLogin::SignedOut
        };
    };
    if let Some(email) = auth
        .pointer("/tokens/id_token")
        .and_then(Value::as_str)
        .and_then(jwt_email)
    {
        return CodexLogin::Email(email);
    }
    let has_key = auth
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    if has_key {
        CodexLogin::ApiKey
    } else if auth.get("tokens").is_some_and(|tokens| !tokens.is_null()) {
        CodexLogin::Unknown
    } else {
        CodexLogin::SignedOut
    }
}

/// Whether `config.toml` keeps the sign-in in the OS keyring. A plain text
/// scan: the setting is one `key = "value"` line at the top level.
fn uses_keyring(dir: &Path) -> bool {
    fs::read_to_string(dir.join("config.toml"))
        .map(|text| {
            text.lines().any(|line| {
                let line = line.trim();
                line.starts_with("cli_auth_credentials_store") && line.contains("keyring")
            })
        })
        .unwrap_or(false)
}

/// The `email` claim of a JWT's payload, decoded locally and unverified:
/// it only labels the account for its owner.
fn jwt_email(token: &str) -> Option<String> {
    jwt_claim(token, "email")?
        .as_str()
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
}

/// One claim of a JWT's payload, decoded locally and unverified.
fn jwt_claim(token: &str, name: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let mut claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims.get_mut(name).map(Value::take)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn jwt(claims: &str) -> String {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!(
            "{}.{}.sig",
            engine.encode(r#"{"alg":"none"}"#),
            engine.encode(claims)
        )
    }

    #[test]
    fn the_email_comes_from_the_id_token_and_nothing_else_is_kept() {
        let dir = TempDir::new("codex-login-email");
        let token = jwt(r#"{"email":"me@example.com","sub":"x"}"#);
        fs::write(
            dir.path().join("auth.json"),
            format!(r#"{{"OPENAI_API_KEY":null,"tokens":{{"id_token":"{token}","access_token":"secret"}}}}"#),
        )
        .unwrap();
        let login = login(dir.path());
        assert_eq!(login, CodexLogin::Email("me@example.com".into()));
        assert_eq!(login.label().as_deref(), Some("me@example.com"));
    }

    #[test]
    fn an_api_key_a_missing_file_and_the_keyring_read_differently() {
        let dir = TempDir::new("codex-login-kinds");
        assert_eq!(read_login(dir.path()), CodexLogin::SignedOut);
        assert_eq!(
            read_login(dir.path()).label().as_deref(),
            Some("not signed in")
        );
        fs::write(
            dir.path().join("config.toml"),
            "model = \"o4\"\ncli_auth_credentials_store = \"keyring\"\n",
        )
        .unwrap();
        assert_eq!(read_login(dir.path()), CodexLogin::Unknown);
        assert_eq!(read_login(dir.path()).label(), None);
        fs::write(
            dir.path().join("auth.json"),
            r#"{"OPENAI_API_KEY":"sk-test","tokens":null}"#,
        )
        .unwrap();
        assert_eq!(read_login(dir.path()), CodexLogin::ApiKey);
        fs::write(
            dir.path().join("auth.json"),
            r#"{"OPENAI_API_KEY":null,"tokens":{"id_token":"not-a-jwt"}}"#,
        )
        .unwrap();
        assert_eq!(read_login(dir.path()), CodexLogin::Unknown);
        fs::write(dir.path().join("auth.json"), r#"{"OPENAI_API_KEY":null}"#).unwrap();
        assert_eq!(read_login(dir.path()), CodexLogin::SignedOut);
    }

    fn auth_with(dir: &Path, access_exp: i64, refresh: &str) {
        let access = jwt(&format!(r#"{{"exp":{access_exp}}}"#));
        let id = jwt(r#"{"email":"me@example.com"}"#);
        fs::write(
            dir.join("auth.json"),
            format!(
                r#"{{"OPENAI_API_KEY":null,"tokens":{{"id_token":"{id}","access_token":"{access}","refresh_token":"{refresh}"}}}}"#
            ),
        )
        .unwrap();
        // A time of its own, so the cache never hands back the last answer.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let later = SystemTime::now()
            + std::time::Duration::from_secs(NEXT.fetch_add(1, Ordering::Relaxed));
        fs::File::options()
            .write(true)
            .open(dir.join("auth.json"))
            .unwrap()
            .set_modified(later)
            .unwrap();
    }

    fn rollout_at(dir: &Path, at: i64) {
        let day = dir.join("sessions/2026/12/25");
        fs::create_dir_all(&day).unwrap();
        let path = day.join("rollout-2026-12-25T00-00-00-x.jsonl");
        fs::write(&path, "{}\n").unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at as u64);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    #[test]
    fn a_lapsed_token_codex_could_not_renew_reads_as_expired() {
        let dir = TempDir::new("codex-login-refused");
        let now = 1_800_000_000;
        let lapsed = now - 3_600;
        auth_with(dir.path(), lapsed, "rt");
        // Lapsed while Codex was not running: renewed at its next start.
        assert!(!login_expired(dir.path(), now));
        rollout_at(dir.path(), lapsed - 10);
        assert!(!login_expired(dir.path(), now));
        // Codex ran after the token lapsed and still holds it: refused.
        rollout_at(dir.path(), lapsed + 600);
        assert!(login_expired(dir.path(), now));
        // A fresh token is signed in, whatever ran before.
        auth_with(dir.path(), now + 86_400, "rt2");
        assert!(!login_expired(dir.path(), now));
    }

    #[test]
    fn without_a_refresh_token_the_sign_in_ends_with_its_access_token() {
        let dir = TempDir::new("codex-login-no-refresh");
        let now = 1_800_000_000;
        auth_with(dir.path(), now + 60, "");
        assert!(!login_expired(dir.path(), now));
        assert!(login_expired(dir.path(), now + 60));
    }

    #[test]
    fn an_api_key_or_no_sign_in_never_expires() {
        let dir = TempDir::new("codex-login-key");
        let now = 1_800_000_000;
        assert!(!login_expired(dir.path(), now));
        let access = jwt(&format!(r#"{{"exp":{}}}"#, now - 10));
        fs::write(
            dir.path().join("auth.json"),
            format!(r#"{{"OPENAI_API_KEY":"sk-test","tokens":{{"access_token":"{access}","refresh_token":""}}}}"#),
        )
        .unwrap();
        assert!(!login_expired(dir.path(), now));
    }
}
