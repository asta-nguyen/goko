//! Run-scoped tokens for `gokoc`: a token names one bot, chat, and turn.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BotCaller {
    pub bot_id: String,
    pub chat_id: String,
    pub turn_id: String,
}

struct Entry {
    caller: BotCaller,
    expires_at: Instant,
}

pub struct CapabilityRegistry {
    entries: Mutex<HashMap<String, Entry>>,
}

impl Default for CapabilityRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// A 64-hex-character token, valid for `ttl`.
    pub fn issue(&self, caller: BotCaller, ttl: Duration) -> String {
        let mut bytes = [0_u8; 32];
        let _ = getrandom::fill(&mut bytes);
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let entry = Entry {
            caller,
            expires_at: Instant::now() + ttl,
        };
        self.entries
            .lock()
            .expect("the capability registry lock")
            .insert(token.clone(), entry);
        token
    }

    /// Resolve a live token; an expired one is removed.
    pub fn authenticate(&self, token: &str) -> Option<BotCaller> {
        let mut entries = self.entries.lock().expect("the capability registry lock");
        let entry = entries.get(token)?;
        if entry.expires_at <= Instant::now() {
            entries.remove(token);
            return None;
        }
        Some(entry.caller.clone())
    }

    pub fn revoke(&self, token: &str) -> bool {
        self.entries
            .lock()
            .expect("the capability registry lock")
            .remove(token)
            .is_some()
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .expect("the capability registry lock")
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller() -> BotCaller {
        BotCaller {
            bot_id: "b1".into(),
            chat_id: "c1".into(),
            turn_id: "t1".into(),
        }
    }

    #[test]
    fn a_token_resolves_and_revokes() {
        let registry = CapabilityRegistry::new();
        let token = registry.issue(caller(), Duration::from_secs(60));
        assert_eq!(token.len(), 64);
        assert_eq!(registry.authenticate(&token), Some(caller()));
        assert!(registry.revoke(&token));
        assert_eq!(registry.authenticate(&token), None);
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn an_expired_token_is_removed() {
        let registry = CapabilityRegistry::new();
        let token = registry.issue(caller(), Duration::from_millis(0));
        assert_eq!(registry.authenticate(&token), None);
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn two_tokens_differ() {
        let registry = CapabilityRegistry::new();
        let first = registry.issue(caller(), Duration::from_secs(60));
        let second = registry.issue(caller(), Duration::from_secs(60));
        assert_ne!(first, second);
    }
}
