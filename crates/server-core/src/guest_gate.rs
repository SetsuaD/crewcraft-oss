//! Gate tokens: the path part of a guest link (docs/plans/EXTERNAL-MEETINGS.md section 3.1). Task T370g.
//!
//! Owns: [`GateKey`], which makes a gate for a meeting and says whether a gate it is shown is one of its own and has not
//! expired. A gate grants nothing but an answer from the public guest listener, and holds nothing of the guest code.
//!
//! Called by: the server's `guest_lab::public`, which keeps the key, and `guests`, which tells a host where a link leads.
//! Calls: nothing of this crate.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// How many characters a gate has.
pub const GATE_LEN: usize = 43;
/// The meeting's id and the expiry, eight bytes each.
const WHAT_LEN: usize = 16;
const TAG_LEN: usize = 16;
/// Keeps these tags apart from any other use of the same key.
const LABEL: &[u8] = b"crewcraft guest gate v1\0";
/// HMAC-SHA256 takes its key in a block of this size, zeros after the key.
const BLOCK_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateError {
    /// Not a gate at all.
    Malformed,
    /// Not made with this key, or changed since.
    Forged,
    /// This key's own, but too late.
    Expired,
}

/// The secret that makes and checks a server's gates.
#[derive(Clone)]
pub struct GateKey(Zeroizing<[u8; BLOCK_LEN]>);

impl fmt::Debug for GateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GateKey([redacted])")
    }
}

impl GateKey {
    pub fn from_bytes(key: [u8; 32]) -> Self {
        let mut block = Zeroizing::new([0; BLOCK_LEN]);
        block[..key.len()].copy_from_slice(&key);
        Self(block)
    }

    pub fn generate() -> Self {
        let mut key = Zeroizing::new([0; 32]);
        OsRng.fill_bytes(&mut *key);
        Self::from_bytes(*key)
    }

    /// The gate of a link to `meeting` that may be used before `expires_ms` (UTC, Unix milliseconds).
    pub fn mint(&self, meeting: u64, expires_ms: u64) -> String {
        let mut gate = [0; WHAT_LEN + TAG_LEN];
        gate[..8].copy_from_slice(&meeting.to_be_bytes());
        gate[8..WHAT_LEN].copy_from_slice(&expires_ms.to_be_bytes());
        let tag = self.tag(&gate[..WHAT_LEN]);
        gate[WHAT_LEN..].copy_from_slice(&tag);
        URL_SAFE_NO_PAD.encode(gate)
    }

    /// The meeting `gate` is for. The tag is looked at before the expiry, so the answer to a guess never says whether it
    /// was once valid.
    pub fn check(&self, gate: &str, now_ms: u64) -> Result<u64, GateError> {
        if gate.len() != GATE_LEN {
            return Err(GateError::Malformed);
        }
        let bytes = URL_SAFE_NO_PAD.decode(gate).map_err(|_| GateError::Malformed)?;
        let (what, tag) = bytes.split_at_checked(WHAT_LEN).ok_or(GateError::Malformed)?;
        if !bool::from(self.tag(what).as_slice().ct_eq(tag)) {
            return Err(GateError::Forged);
        }
        let number = |bytes: &[u8]| bytes.iter().fold(0, |number, &byte| (number << 8) | u64::from(byte));
        if now_ms >= number(&what[8..]) {
            return Err(GateError::Expired);
        }
        Ok(number(&what[..8]))
    }

    fn tag(&self, what: &[u8]) -> [u8; TAG_LEN] {
        let whole = Hmac::<Sha256>::new((&*self.0).into()).chain_update(LABEL).chain_update(what).finalize().into_bytes();
        let mut tag = [0; TAG_LEN];
        tag.copy_from_slice(&whole[..TAG_LEN]);
        tag
    }
}
