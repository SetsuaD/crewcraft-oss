//! The operator's operations on a person's way in (task T468): list their devices, stop one of them, and let them start
//! over after they lost their authenticator, forgot their password or left.
//!
//! Owns: these operations on an open account store, their lines in the audit log, and the sentence an operator reads
//! when one is refused.
//! Called by: the commands in `main` when no server runs, and by `control` for a running server, so both answer alike.
//! Does not own: the rules (`account_store`), inviting the person again (`lab_admin::invite`), or their rooms and what
//! they wrote, which none of this changes.
//!
//! Each change leaves one line in the audit log, a refusal or a change that was made before none:
//! - `device.revoke <email> <number>`
//! - `person.add <email>` (task T497)
//! - `person.reset <email>`
//! - `person.moderator <email> <on or off>` (task T486)
//! - `person.archives <email> <rooms they were put in>` (task T496)

use crewcraft_server_core::account_store::{AccountStore, AppendLog, StoreError};
use crewcraft_server_core::archive_people::ArchivesOf;
use crewcraft_server_core::devices::DeviceError;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::service;

use crate::service_admin::{Record, ServiceDevice};

/// Why the store refused, in words for the operator.
fn explain(email: &str, error: &StoreError) -> String {
    match error {
        StoreError::NoSuchPerson => format!("no one has an account or an unused invitation as {email}"),
        StoreError::Device(DeviceError::NoSuchDevice) => format!("{email} has no device with that number"),
        other => format!("the account store refused: {other}"),
    }
}

/// These operations are for people: a service has its own, which say what else changes.
fn person(email: &str) -> Result<(), String> {
    match service::name_of(email) {
        Some(name) => Err(format!("{email} is the service {name}; use the service commands")),
        None => Ok(()),
    }
}

/// The person's devices, by number, revoked ones included. A person who started over still has their old ones listed.
pub fn devices<L: AppendLog>(accounts: &AccountStore<L>, email: &str) -> Result<Vec<ServiceDevice>, String> {
    person(email)?;
    let listed = accounts.devices_of(email);
    if listed.is_empty() {
        return Err(format!("no one has enrolled a device as {email}"));
    }
    Ok(listed.into_iter().map(|device| ServiceDevice { id: device.id, name: device.name, revoked: device.revoked }).collect())
}

/// Stop device `device` of the person. `Ok(false)` when it was revoked already.
pub fn revoke<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, email: &str, device: u64) -> Result<bool, String> {
    person(email)?;
    let revoked = accounts.revoke_device(email, device).map_err(|error| explain(email, &error))?;
    if revoked {
        record.operator(&format!("device {device} of {email} is revoked"), &["device.revoke", email, &device.to_string()])?;
    }
    Ok(revoked)
}

/// Name a person before their first sign-in (task T497). `Ok(false)` when they were named already.
pub fn add<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, email: &str) -> Result<bool, String> {
    person(email)?;
    let added = accounts.expect_person(email).map_err(|error| match error {
        StoreError::PersonExists => format!("{email} has an account already"),
        other => explain(email, &other),
    })?;
    if added {
        record.operator(&format!("{email} is added"), &["person.add", email])?;
    }
    Ok(added)
}

/// Make the person a moderator of the server, or no longer (task T486). `Ok(false)` when they were that already.
pub fn moderator<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, email: &str, on: bool) -> Result<bool, String> {
    person(email)?;
    let changed = accounts.set_moderator(email, on).map_err(|error| explain(email, &error))?;
    if changed {
        let now = if on { "is a moderator" } else { "is no longer a moderator" };
        record.operator(&format!("{email} {now}"), &["person.moderator", email, if on { "on" } else { "off" }])?;
    }
    Ok(changed)
}

/// Put the person in every archive room, so that they can read and search it (`DurableServer::put_in_archives`, task T496).
pub fn archives<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    email: &str,
    one_to_one: bool,
    dry_run: bool,
) -> Result<ArchivesOf, String> {
    person(email)?;
    if !accounts.knows(email) {
        return Err(format!("no one has an account as {email}, and no one was added as that"));
    }
    let of = rooms.put_in_archives(email, one_to_one, dry_run).map_err(|error| format!("the rooms refused: {error:?}"))?;
    if !dry_run && of.added > 0 {
        record.operator(&format!("{email} is in {} more archive rooms", of.added), &["person.archives", email, &of.added.to_string()])?;
    }
    Ok(of)
}

/// Let the person start over (`AccountStore::reset_person`). Returns how many of their devices stopped working.
pub fn reset<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, email: &str) -> Result<usize, String> {
    person(email)?;
    let devices = accounts.reset_person(email).map_err(|error| explain(email, &error))?;
    record.operator(&format!("{email} starts over"), &["person.reset", email])?;
    Ok(devices)
}
