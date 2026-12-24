//! Who a Codex account is signed in as, read from its own `auth.json`.
//!
//! Codex keeps the sign-in in `<CODEX_HOME>/auth.json`: either an API key or
//! ChatGPT tokens whose `id_token` (a JWT) carries the account's e-mail. Only
//! that e-mail is taken, by decoding the token's payload locally; no token is
//! verified, kept, logged or sent anywhere. When `config.toml` asks Codex to
//! keep the sign-in in the OS keyring instead, the file says nothing, so the
//! sign-in reads as unknown rather than signed out.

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

type Cache = HashMap<PathBuf, (Option<SystemTime>, Option<SystemTime>, CodexLogin)>;
static LOGINS: Mutex<Option<Cache>> = Mutex::new(None);

/// The sign-in of the Codex home `dir`, cached until `auth.json` or
/// `config.toml` changes (the accounts view is rebuilt every few seconds).
pub fn login(dir: &Path) -> CodexLogin {
    let modified = |name: &str| fs::metadata(dir.join(name)).and_then(|m| m.modified()).ok();
    let (auth_at, config_at) = (modified("auth.json"), modified("config.toml"));
    let mut cache = LOGINS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((auth, config, login)) = cache.get(dir) {
        if *auth == auth_at && *config == config_at {
            return login.clone();
        }
    }
    let login = read_login(dir);
    cache.insert(dir.to_owned(), (auth_at, config_at, login.clone()));
    login
}

fn read_login(dir: &Path) -> CodexLogin {
    let auth = fs::read_to_string(dir.join("auth.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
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
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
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
}
