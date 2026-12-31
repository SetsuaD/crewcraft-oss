//! An invitation for another device of somebody who has one already, made from that one (docs/SPEC.md section 2; task T630).
//!
//! Owns: `invite`, which says who gets one and what they prove for it. Called by `stored_device_auth`, with the account store
//! held after the session was checked. Does not own: making the invitation (`administration::invitation`), or signing the other
//! devices out once the new one is there (`account_store`).
//!
//! Somebody with a password on this server proves with a code of their authenticator that it is them, so whoever finds a device
//! open gets no way in for one of their own. Wrong codes count with those of sign-in, and one that was used does not count
//! again. Somebody who signs in only through their organization has no code here: the organization asks them on the new device.
//!
//! It lasts an hour, takes the place of one that was not used, and is written to the audit log before it is made.

use std::sync::Mutex;

use crewcraft_accounts::throttle::Throttle;
use crewcraft_accounts::totp_guard::SKEW_STEPS;
use crewcraft_proto::administration::Invitation;
use crewcraft_proto::devices::AuthenticatorCode;
use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::devices::MAX_DEVICES;
use crewcraft_server_core::dispatch::{E_CODE_NEEDED, E_CODE_WRONG, E_OTHER, E_OVER_QUOTA, E_RATE_LIMITED};
use crewcraft_totp::Totp;

use crate::administration;
use crate::audit_file::Audit;

/// How long the person has to use it.
pub const LASTS_MS: u64 = 60 * 60 * 1000;

/// Whoever asks, and what the server knows besides the accounts.
pub struct Asking<'a> {
    pub user: &'a str,
    pub code: Option<AuthenticatorCode>,
    /// Whether people sign in through their organization.
    pub organization: bool,
    pub audit: Option<&'a Audit>,
    pub now_ms: u64,
}

/// Make it, or say with an error code why not.
pub fn invite(store: &mut AccountStore, throttle: &Mutex<Throttle>, asking: &Asking<'_>) -> Result<Invitation, u16> {
    let Asking { user, code, organization, audit, now_ms } = *asking;
    if store.own_devices(user, now_ms).len() >= MAX_DEVICES {
        return Err(E_OVER_QUOTA);
    }
    let person = store.person(user).ok_or(E_OTHER)?;
    if person.password_phc.is_some() {
        let code = code.ok_or(E_CODE_NEEDED)?;
        // The store is locked first and then the throttle, as at sign-in.
        let mut throttle = throttle.lock().map_err(|_| E_OTHER)?;
        throttle.check(user, now_ms).map_err(|_| E_RATE_LIMITED)?;
        let secret = store.totp_secret(user).map_err(|_| E_OTHER)?;
        let totp = Totp::with_defaults(secret.to_vec()).map_err(|_| E_OTHER)?;
        let Some(counter) = totp.verify(code.as_str(), now_ms / 1000, SKEW_STEPS, Some(person.last_totp_counter)) else {
            throttle.fail(user, now_ms);
            return Err(E_CODE_WRONG);
        };
        store.accept_totp(user, counter).map_err(|_| E_OTHER)?;
        throttle.succeed(user);
    }
    audit.ok_or(E_OTHER)?.record(user, &["device.invite"], now_ms).map_err(|_| E_OTHER)?;
    administration::invitation(store, user, Some(LASTS_MS), organization, now_ms)
}
