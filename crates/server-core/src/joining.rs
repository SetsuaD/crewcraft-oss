//! The joining link (task T637): one link for everybody of an organization, in place of an invitation for each person.
//!
//! Owns: what the server keeps of the link (its public key, whose addresses may use it, and until when), and who gets an
//! account through it. The link itself lets nobody in: the server's identity provider signs the person in first
//! (`crewcraft-bootstrap`), and `AccountStore::join` then makes an ordinary invitation for the address the provider
//! vouches for, which that same connection uses at once. So an account is made in one place, whichever link was used.
//! Does not own: the provider's checks, the connection, or showing the link.

use crewcraft_accounts::identity::normalize_email;

use crate::account_op::AccountOp;
use crate::account_store::{AccountStore, AppendLog, StoreError};
use crate::invites::Invite;

/// The most domains one link is for.
pub const MAX_DOMAINS: usize = 10;
/// How long the invitation `join` makes may be used. The connection that asked for it uses it at once.
const PLACE_MS: u64 = 60_000;

/// What is kept of the link. Whoever has the link has its private key; that is never here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoiningLink {
    /// The key a device proves to have before the server answers it.
    pub bootstrap_pub: [u8; 32],
    /// Whose addresses may use it: what stands after the `@`, as `domain` writes it. 1 to `MAX_DOMAINS`.
    pub domains: Vec<String>,
    pub made_ms: u64,
    /// It works while `now_ms < expires_ms`.
    pub expires_ms: u64,
}

impl JoiningLink {
    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_DOMAINS).contains(&self.domains.len())
            && self.domains.iter().all(|given| domain(given).as_ref() == Some(given))
            && self.made_ms < self.expires_ms
    }

    /// Whether `email`, in canonical form, is an address at one of the domains.
    fn is_for(&self, email: &str) -> bool {
        email.rsplit_once('@').is_some_and(|(_, at)| self.domains.iter().any(|domain| domain == at))
    }
}

/// `example.org` out of what an operator types, also `@Example.org`; `None` when no address can end in it.
pub fn domain(text: &str) -> Option<String> {
    let text = text.trim();
    let address = normalize_email(&format!("a@{}", text.strip_prefix('@').unwrap_or(text))).ok()?;
    address.strip_prefix("a@").filter(|domain| !domain.contains('@')).map(str::to_owned)
}

/// Why somebody the provider signed in gets no account through the link. Nothing was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinRefusal {
    /// The address, or who the provider says they are, has an account already.
    HasAccount,
    /// The link is over, or is not for this address.
    NotAllowed,
    Store(StoreError),
}

impl<L: AppendLog> AccountStore<L> {
    /// Keep `link` in place of the one before, whose holders then get nowhere; `None` ends it. `Ok(false)`, and nothing
    /// written, when there was none to end.
    pub fn set_joining(&mut self, link: Option<JoiningLink>) -> Result<bool, StoreError> {
        if link.is_none() && self.joining.is_none() && self.healthy() {
            return Ok(false);
        }
        self.commit(AccountOp::Joining { link }).map(|()| true)
    }

    /// The link, while it works.
    pub fn joining(&self, now_ms: u64) -> Option<&JoiningLink> {
        self.joining.as_ref().filter(|link| now_ms < link.expires_ms && self.healthy())
    }

    /// Whether `bootstrap_pub` is the key of the link, and the link works.
    pub fn joins(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> bool {
        self.joining(now_ms).is_some_and(|link| link.bootstrap_pub == *bootstrap_pub)
    }

    /// Whether the server answers a device that has this key: that of an unused invitation, or of the link.
    pub fn bootstrap_key_live(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> bool {
        self.is_invite_pending(bootstrap_pub, now_ms) || self.joins(bootstrap_pub, now_ms)
    }

    /// Make the invitation `place` for `email`, whom the provider signed in as `identity` (issuer and subject) on a
    /// connection that came with the link `bootstrap_pub`. The provider must vouch for the address. It is for a first
    /// device only: who has an account adds a device from one they have, or with an invitation.
    pub fn join(&mut self, bootstrap_pub: &[u8; 32], place: [u8; 32], email: &str, identity: (&str, &str), now_ms: u64) -> Result<(), JoinRefusal> {
        let link = self.joining(now_ms).filter(|link| link.bootstrap_pub == *bootstrap_pub);
        if !link.is_some_and(|link| link.is_for(email)) {
            return Err(JoinRefusal::NotAllowed);
        }
        if self.person(email).is_some() || self.person_for_external(identity.0, identity.1).is_some() {
            return Err(JoinRefusal::HasAccount);
        }
        let invite = Invite { email: email.to_owned(), bootstrap_pub: place, expires_ms: now_ms.saturating_add(PLACE_MS) };
        self.issue_invite(invite, now_ms).map_err(JoinRefusal::Store)
    }
}
