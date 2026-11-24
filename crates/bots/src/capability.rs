//! Run-scoped capability tokens: `gokoc` authenticates with one instead of
//! the daemon token, and it dies with its turn.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The bot, chat, and turn a capability authorizes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BotCaller {
    pub bot_id: String,
    pub chat_id: String,
    pub turn_id: String,
}

struct Entry {
    caller: BotCaller,
    /// `None` while the turn runs; set when the turn ends.
    expires_at: Option<Instant>,
}

#[derive(Default)]
pub struct CapabilityRegistry {
    entries: Mutex<HashMap<String, Entry>>,
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint 64 hex characters from 32 random bytes and remember them.
    pub fn issue(&self, bot_id: &str, chat_id: &str, turn_id: &str) -> String {
        let mut bytes = [0_u8; 32];
        if getrandom::fill(&mut bytes).is_err() {
            // getrandom only fails where no OS entropy exists; a zero token
            // would be worse than no token, so fall back to the address of a
            // fresh allocation plus the clock.
            let now = Instant::now();
            bytes[..16].copy_from_slice(&now.elapsed().as_nanos().to_ne_bytes());
            let address = &bytes as *const _ as usize as u128;
            bytes[16..].copy_from_slice(&address.to_ne_bytes());
        }
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let caller = BotCaller {
            bot_id: bot_id.to_owned(),
            chat_id: chat_id.to_owned(),
            turn_id: turn_id.to_owned(),
        };
        self.entries.lock().unwrap().insert(
            token.clone(),
            Entry {
                caller,
                expires_at: None,
            },
        );
        token
    }

    /// Remove the token now.
    pub fn revoke(&self, token: &str) {
        self.entries.lock().unwrap().remove(token);
    }

    /// Keep the token valid for `grace` from now, then forget it. Called when
    /// its turn ends, so the bot can still make its last item calls.
    pub fn expire_after(&self, token: &str, grace: Duration) {
        if let Some(entry) = self.entries.lock().unwrap().get_mut(token) {
            entry.expires_at = Some(Instant::now() + grace);
        }
    }

    /// The caller a live token authorizes. An expired token is removed and
    /// refused.
    pub fn authenticate(&self, token: &str) -> Option<BotCaller> {
        let mut entries = self.entries.lock().unwrap();
        match entries.get(token) {
            Some(entry) if entry.expires_at.is_none_or(|at| at > Instant::now()) => {
                Some(entry.caller.clone())
            }
            Some(_) => {
                entries.remove(token);
                None
            }
            None => None,
        }
    }

    /// How many tokens are held (live or in their grace).
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::CapabilityRegistry;
    use std::time::Duration;

    #[test]
    fn a_live_capability_authenticates_and_a_revoked_one_does_not() {
        let registry = CapabilityRegistry::new();
        let token = registry.issue("b1", "c1", "t1");
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let caller = registry.authenticate(&token).unwrap();
        assert_eq!(caller.bot_id, "b1");
        assert_eq!(caller.chat_id, "c1");
        assert_eq!(caller.turn_id, "t1");
        assert_eq!(registry.len(), 1);

        registry.revoke(&token);
        assert!(registry.authenticate(&token).is_none());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn a_token_expires_after_its_grace() {
        let registry = CapabilityRegistry::new();
        let token = registry.issue("b1", "c1", "t1");
        registry.expire_after(&token, Duration::from_millis(20));
        assert!(registry.authenticate(&token).is_some());
        std::thread::sleep(Duration::from_millis(40));
        assert!(registry.authenticate(&token).is_none());
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn two_tokens_differ() {
        let registry = CapabilityRegistry::new();
        assert_ne!(
            registry.issue("b1", "c1", "t1"),
            registry.issue("b1", "c1", "t1")
        );
        assert_eq!(registry.len(), 2);
    }
}
