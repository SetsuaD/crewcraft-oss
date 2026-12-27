//! Server-side sign-in sessions. The server keeps only the SHA-256 of each token, so a copy of the session table cannot
//! be replayed as sign-ins (docs/SECURITY-DESIGN.md: server-side sessions). Task T114.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// A session ends after this long without a request...
pub const IDLE_MS: u64 = 30 * 60 * 1000;
/// ...and at this age however busy it is.
pub const ABSOLUTE_MS: u64 = 12 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub user: String,
    pub device: String,
    pub created_ms: u64,
    pub last_seen_ms: u64,
}

#[derive(Debug, Default)]
pub struct Sessions {
    sessions: HashMap<String, Session>,
}

impl Sessions {
    pub fn new() -> Self {
        Self { sessions: HashMap::new() }
    }

    /// Start a session from 32 bytes the caller drew from the operating system's RNG. Returns the token the client keeps:
    /// those bytes in base64url without padding (43 characters). Only SHA-256 of the token string is stored.
    pub fn create(&mut self, random: [u8; 32], user: &str, device: &str, now_ms: u64) -> String {
        let token = token_for(random);
        let key = token_key(&token);
        self.sessions.insert(key, Session { user: user.to_string(), device: device.to_string(), created_ms: now_ms, last_seen_ms: now_ms });
        token
    }

    /// The session for a token if it is live: less than `IDLE_MS` since it was last seen and less than `ABSOLUTE_MS`
    /// since it was created. A live lookup sets `last_seen_ms = now_ms` and returns the updated session; a dead one is
    /// removed and gives `None`, as does an unknown token.
    pub fn validate(&mut self, token: &str, now_ms: u64) -> Option<Session> {
        self.validate_matching(token, now_ms, |_| true)
    }

    /// Validate a token against the user and device identified by the verified client certificate.
    /// A mismatched identity leaves the owner's session untouched.
    pub fn validate_for(&mut self, token: &str, user: &str, device: &str, now_ms: u64) -> Option<Session> {
        self.validate_matching(token, now_ms, |session| session.user == user && session.device == device)
    }

    /// `validate_for` for a stream that kept only the SHA-256 of the token (it dropped the bearer secret after
    /// sign-in). Same expiry and identity rules.
    pub fn validate_hash_for(&mut self, token_sha256: &[u8; 32], user: &str, device: &str, now_ms: u64) -> Option<Session> {
        self.validate_key_matching(hex(token_sha256), now_ms, |session| session.user == user && session.device == device)
    }

    /// Resume a session by the SHA-256 of its token after its connection was lost (task T240): the same identity rules
    /// as `validate_hash_for`, but live for `ABSOLUTE_MS` from creation however long it sat idle (a phone in the
    /// background). A success refreshes `last_seen_ms`; an expired session is removed.
    pub fn resume_hash_for(&mut self, token_sha256: &[u8; 32], user: &str, device: &str, now_ms: u64) -> Option<Session> {
        self.check_key(hex(token_sha256), now_ms, false, |session| session.user == user && session.device == device)
    }

    /// Whether the session with this token hash belongs to `user` on `device` (live or not yet removed). Nothing changes.
    pub fn owned_by(&self, token_sha256: &[u8; 32], user: &str, device: &str) -> bool {
        self.sessions.get(&hex(token_sha256)).is_some_and(|session| session.user == user && session.device == device)
    }

    fn validate_matching(&mut self, token: &str, now_ms: u64, matches_identity: impl FnOnce(&Session) -> bool) -> Option<Session> {
        self.validate_key_matching(token_key(token), now_ms, matches_identity)
    }

    fn validate_key_matching(&mut self, key: String, now_ms: u64, matches_identity: impl FnOnce(&Session) -> bool) -> Option<Session> {
        self.check_key(key, now_ms, true, matches_identity)
    }

    /// The live session under `key` for a matching identity, with the idle limit checked only when `idle` is true.
    fn check_key(&mut self, key: String, now_ms: u64, idle: bool, matches_identity: impl FnOnce(&Session) -> bool) -> Option<Session> {
        let session = self.sessions.get_mut(&key)?;
        if !matches_identity(session) {
            return None;
        }
        let awake = !idle || now_ms.saturating_sub(session.last_seen_ms) < IDLE_MS;
        if awake && now_ms.saturating_sub(session.created_ms) < ABSOLUTE_MS {
            session.last_seen_ms = now_ms;
            return Some(session.clone());
        }
        self.sessions.remove(&key);
        None
    }

    /// Put back a session by the SHA-256 of its token (a durable store replaying its records). The token itself is
    /// never needed or kept.
    pub fn restore(&mut self, token_sha256: [u8; 32], session: Session) {
        self.sessions.insert(hex(&token_sha256), session);
    }

    /// Whether a session (live or not yet expired out) has this token hash.
    pub fn contains_hash(&self, token_sha256: &[u8; 32]) -> bool {
        self.sessions.contains_key(&hex(token_sha256))
    }

    /// End a session by the SHA-256 of its token; false if unknown.
    pub fn revoke_hash(&mut self, token_sha256: &[u8; 32]) -> bool {
        self.sessions.remove(&hex(token_sha256)).is_some()
    }

    /// End one session; false if the token is unknown.
    pub fn revoke(&mut self, token: &str) -> bool {
        let key = token_key(token);
        self.sessions.remove(&key).is_some()
    }

    /// End every session of `user` on `device`; returns how many.
    pub fn revoke_device(&mut self, user: &str, device: &str) -> usize {
        let keys: Vec<String> =
            self.sessions.iter().filter(|(_, session)| session.user == user && session.device == device).map(|(key, _)| key.clone()).collect();
        let count = keys.len();
        for key in keys {
            self.sessions.remove(&key);
        }
        count
    }

    /// End every session of `user`; returns how many.
    pub fn revoke_user(&mut self, user: &str) -> usize {
        let keys: Vec<String> = self.sessions.iter().filter(|(_, session)| session.user == user).map(|(key, _)| key.clone()).collect();
        let count = keys.len();
        for key in keys {
            self.sessions.remove(&key);
        }
        count
    }

    /// The sessions of `user` on `device`, live or not yet removed, by the SHA-256 of their tokens (task T469).
    pub fn on_device(&self, user: &str, device: &str) -> Vec<([u8; 32], &Session)> {
        let of_device = self.sessions.iter().filter(|(_, session)| session.user == user && session.device == device);
        of_device.filter_map(|(key, session)| Some((unhex(key)?, session))).collect()
    }

    /// What the table is keyed by, sorted: the lowercase hex SHA-256 of each live token. (Lets a test prove no raw
    /// token is kept.)
    pub fn stored_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.sessions.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

/// The token a client keeps for 32 random bytes: base64url without padding (43 characters).
pub fn token_for(random: [u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(random.as_slice())
}

/// The SHA-256 of a token string: the only form of a token that is stored or journaled.
pub fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn token_key(token: &str) -> String {
    hex(&token_hash(token))
}

/// What `hex` was given; `None` for anything it cannot have written.
fn unhex(key: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    for (at, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(key.get(2 * at..2 * at + 2)?, 16).ok()?;
    }
    Some(bytes)
}

fn hex(bytes: &[u8; 32]) -> String {
    let mut key = String::with_capacity(64);
    for byte in bytes {
        key.push_str(&format!("{:02x}", *byte));
    }
    key
}
