//! The operator's commands for the joining link (task T637): make it, say what there is, and end it.
//!
//! Owns: what the operator may ask for, the words about it, and its lines in the audit log.
//! Called by: `joining-link` in `main` when no server runs, and by `control` for a running server, so both answer alike.
//! Does not own: the link (`crewcraft_server_core::joining`), its code, which only the operator sees (`lab_admin`), or
//! who gets an account through it.
//!
//! Lines in the audit log: `joining.make <days> <domains>`, `joining.end`, and `person.join <email>` by the person
//! (`lab_bootstrap`).

use chrono::DateTime;
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::joining::{JoiningLink, MAX_DOMAINS, domain};

use crate::lab_admin::{self, InviteReceipt, ProtectedDisplay};
use crate::service_admin::Record;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a link works when nothing else is said, and at most, in days.
pub const DAYS: u64 = 30;
pub const MAX_DAYS: u64 = 365;

/// Make the link for everybody at `domains`, and show its code. The one before no longer works, also when the new code
/// cannot be shown.
pub fn make<L: AppendLog>(
    accounts: &mut AccountStore<L>,
    domains: &[&str],
    days: u64,
    now_ms: u64,
    display: &mut dyn ProtectedDisplay,
) -> Result<InviteReceipt, String> {
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(format!("a joining link works for 1 to {MAX_DAYS} days"));
    }
    let mut at = Vec::new();
    for given in domains {
        let domain = domain(given).ok_or_else(|| format!("{given} is not what stands after the @ of an address, such as example.org"))?;
        if !at.contains(&domain) {
            at.push(domain);
        }
    }
    if at.is_empty() || at.len() > MAX_DOMAINS {
        return Err(format!("say whose addresses may join: 1 to {MAX_DOMAINS} domains, such as example.org"));
    }
    let everybody = format!("everybody at {}", at.join(", "));
    let expires_ms = now_ms.saturating_add(days * DAY_MS);
    lab_admin::issue_code(accounts, everybody, expires_ms, display, |accounts, bootstrap_pub| {
        accounts.set_joining(Some(JoiningLink { bootstrap_pub, domains: at, made_ms: now_ms, expires_ms })).map(|_| ())
    })
    .map_err(|error| error.to_string())
}

/// Record that the link was shown.
pub fn shown(record: Record<'_>, domains: &[&str], days: u64) -> Result<(), String> {
    record.operator("the joining link was shown and works", &["joining.make", &days.to_string(), &domains.join(" ")])
}

/// End the link; `Ok(false)` when there was none.
pub fn end<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>) -> Result<bool, String> {
    let ended = accounts.set_joining(None).map_err(|error| format!("the account store refused: {error}"))?;
    if ended {
        record.operator("the joining link is ended", &["joining.end"])?;
    }
    Ok(ended)
}

/// What there is, as a sentence. The link itself is not kept, so it cannot be shown again.
pub fn show<L: AppendLog>(accounts: &AccountStore<L>, now_ms: u64) -> String {
    let Some(link) = accounts.joining(now_ms) else { return "There is no joining link.".to_owned() };
    let until = i64::try_from(link.expires_ms).ok().and_then(DateTime::from_timestamp_millis).map(|at| at.date_naive().to_string());
    format!("A joining link works until {} (UTC), for everybody at {}.", until.unwrap_or_default(), link.domains.join(", "))
}
