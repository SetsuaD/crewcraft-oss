//! The operator's operations on service accounts (task T620c): make one, list its devices, revoke one device, remove
//! the service. A service account is another program's identity (`crewcraft_server_core::service`); its invitations
//! are issued by `lab_admin::invite_service`. Task T620e adds putting a service in a room and taking it out (`join`,
//! `leave`): only the operator does that, and no other way of adding a member accepts a service's address. Since task
//! T620i, removing a service also takes it out of the rooms it is in. Task T622b adds letting a service read a room it
//! is in (`reading`), and the list of its rooms (`rooms_of`). Task T519 adds making the room for a person's notices before
//! the first one (`notice_room`), task T552 letting people write to a service directly (`direct`), and task
//! T554 letting one read rooms it is not in (`look`).
//!
//! Owns: these operations on an open account store and room store, their lines in the audit log (`Record`, task
//! T620k), and the sentence an operator reads when one is refused.
//! Called by: the commands in `main` when no server runs, and by `control` for a running server, so both answer alike.
//! Does not own: the rules themselves (`account_store`), or anything a service does once it is enrolled.

use crewcraft_server_core::account_store::{AccountStore, AppendLog, StoreError};
use crewcraft_server_core::devices::DeviceError;
use crewcraft_server_core::durable::{DurableError, DurableServer};
use crewcraft_server_core::members::MemberError;
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::room::{Role, RoomError};
use crewcraft_server_core::room_service::ServiceError;
use crewcraft_server_core::server::ServerError;
use crewcraft_server_core::service;
use crewcraft_server_core::service_notice::{Ahead, MAX_NOTICE_ROOMS, NoticeError};
use crewcraft_server_core::service_reads::LetReadError;

use crate::audit_file::{Audit, operator_name};
use crate::lab_admin::AdminError;

/// One device of a service, as `devices` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDevice {
    pub id: u64,
    pub name: String,
    pub revoked: bool,
}

/// Why the store refused, in words for the operator.
pub fn explain(name: &str, error: &StoreError) -> String {
    match error {
        StoreError::BadField => {
            format!("{name:?} is not a service name: use 1 to {} characters of a-z, 0-9 and '-', starting with a letter", service::MAX_NAME)
        }
        StoreError::ServiceExists => format!("a service named {name} was made before; a name is never used twice, a removed service's included"),
        StoreError::NoSuchService => format!("there is no service named {name}"),
        StoreError::Device(DeviceError::NoSuchDevice) => format!("the service {name} has no device with that number"),
        StoreError::Device(DeviceError::TooMany) => format!("the service {name} has as many devices as an account may have; revoke one first"),
        other => format!("the account store refused: {other}"),
    }
}

/// Why `lab_admin::invite_service` did not show an invitation for the service `name`.
pub fn explain_invite(name: &str, error: &AdminError) -> String {
    match error {
        AdminError::Store(refusal) => explain(name, refusal),
        AdminError::BadServiceName => explain(name, &StoreError::BadField),
        other => other.to_string(),
    }
}

/// The audit log an operation records itself in, and the time it happens (task T620k). Each operation that changed
/// something leaves one line per change; a refusal, or an operation that changed nothing, leaves none:
/// - `service.create <service>`, `service.remove <service>`
/// - `service.code <service>`: an invitation for a device was shown
/// - `service.revoke <service> device <number>`
/// - `service.join <service> <room> by <owner>`, `service.leave <service> <room> by <owner or the service>`
/// - `service.read <service> <room> on by <owner>`, or `off`
/// - `service.direct <service> on`, or `off` (T552), and `service.look <service> on`, or `off` (T554)
/// - `service.notice-room <service> <room> for <person>`, and `pinned` when it was put at the top of their list (T519)
/// - `service.enroll <service> device <number>`, by the service itself (`lab_bootstrap`).
#[derive(Clone, Copy)]
pub struct Record<'a> {
    pub audit: &'a Audit,
    pub now_ms: u64,
}

impl Record<'_> {
    /// Record `parts` as the operator's action. `done` says what is so by now, for the case that it cannot be recorded.
    pub(crate) fn operator(self, done: &str, parts: &[&str]) -> Result<(), String> {
        let written = self.audit.record(&operator_name(), parts, self.now_ms);
        written.map_err(|error| format!("{done}, but the audit entry could not be written: {error}"))
    }
}

/// Record that an invitation for a device of the service `name` was shown.
pub fn code_shown(record: Record<'_>, name: &str) -> Result<(), String> {
    record.operator(&format!("the invitation for the service {name} was shown and works"), &["service.code", name])
}

/// Make the service account `name`.
pub fn create<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, name: &str) -> Result<(), String> {
    accounts.create_service(name, record.now_ms).map_err(|error| explain(name, &error))?;
    record.operator(&format!("the service {name} is made"), &["service.create", name])
}

/// The devices of the service `name`, by number, revoked ones included.
pub fn devices<L: AppendLog>(accounts: &AccountStore<L>, name: &str) -> Result<Vec<ServiceDevice>, String> {
    if accounts.service(name).is_none() {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let listed = accounts.devices_of(&service::address(name));
    Ok(listed.into_iter().map(|device| ServiceDevice { id: device.id, name: device.name, revoked: device.revoked }).collect())
}

/// Revoke device `device` of the service `name`. `Ok(false)` when it was revoked already.
pub fn revoke<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, name: &str, device: u64) -> Result<bool, String> {
    if accounts.service(name).is_none() {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let revoked = accounts.revoke_device(&service::address(name), device).map_err(|error| explain(name, &error))?;
    if revoked {
        let done = format!("device {device} of the service {name} is revoked");
        record.operator(&done, &["service.revoke", name, "device", &device.to_string()])?;
    }
    Ok(revoked)
}

/// Remove the service `name` for good: its devices stop working, its unused invitation is withdrawn, its name stays
/// taken, and it is taken out of every room it is in (task T620i). Returns how many rooms that was.
///
/// The account goes first, so that nothing connects as the service while its rooms are worked through. In each room
/// the service leaves in its own name, which every member may, so no room owner has to be named. If the work stopped
/// between the two steps, or a room could not be changed, the service is gone and still listed: running this again
/// for the removed service takes it out of the rooms that are left, and it is refused only once nothing is. A line
/// that cannot be written to the audit log stops none of it and is reported at the end.
pub fn remove<L: AppendLog>(accounts: &mut AccountStore<L>, rooms: &mut DurableServer, record: Record<'_>, name: &str) -> Result<usize, String> {
    let Some(account) = accounts.service(name) else {
        return Err(explain(name, &StoreError::NoSuchService));
    };
    let address = service::address(name);
    let listed: Vec<String> = rooms.server().rooms_of(&address).into_iter().map(|room| room.slug).collect();
    let done = format!("the service {name} is removed");
    let mut recorded = Ok(());
    if !account.removed {
        accounts.remove_service(name).map_err(|error| explain(name, &error))?;
        recorded = record.operator(&done, &["service.remove", name]);
    } else if listed.is_empty() {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let mut kept = Vec::new();
    for room in &listed {
        if rooms.remove_member(room, &address, &address).is_err() {
            kept.push(room.as_str());
        } else {
            recorded = recorded.and(record.operator(&done, &["service.leave", name, room, "by", &address]));
        }
    }
    if kept.is_empty() {
        recorded.map(|()| listed.len())
    } else {
        Err(format!(
            "the service {name} is removed and its devices no longer work, but it could not be taken out of {}; run service-remove again",
            kept.join(", ")
        ))
    }
}

/// Put the service `name` in `room` as a member, in the name of `owner`, who must be an owner or moderator there (as
/// `add-member` asks). The service must exist and not be removed. A direct message is refused: a third member would
/// make it an ordinary room.
pub fn join<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    room: &str,
    owner: &str,
) -> Result<(), String> {
    if !accounts.service(name).is_some_and(|account| !account.removed) {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    if rooms.is_direct(room) {
        return Err(format!("{room} is a direct message; a service is put in a room"));
    }
    let added = rooms.add_member(room, owner, &service::address(name), Role::Member);
    added.map_err(|error| explain_room(&format!("{owner} is not in {room}"), name, room, owner, &error))?;
    record.operator(&format!("the service {name} is in {room}"), &["service.join", name, room, "by", owner])
}

/// Take the service `name` out of `room`, in the name of `owner`. A removed service can still be taken out.
pub fn leave<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    room: &str,
    owner: &str,
) -> Result<(), String> {
    if accounts.service(name).is_none() {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let removed = rooms.remove_member(room, owner, &service::address(name));
    removed.map_err(|error| explain_room(&format!("{owner} or the service {name} is not in {room}"), name, room, owner, &error))?;
    record.operator(&format!("the service {name} is out of {room}"), &["service.leave", name, room, "by", owner])
}

/// Let the service `name` read `room` from now on, or end that, in the name of `owner`, who must be an owner there (task
/// T622b). The room gets a line that says it. `Ok(false)` when it was so already. Reading by a removed service can still
/// be ended.
pub fn reading<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    room: &str,
    owner: &str,
    on: bool,
) -> Result<bool, String> {
    if !accounts.service(name).is_some_and(|account| !on || !account.removed) {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let changed = rooms.let_service_read(room, owner, &service::address(name), on, record.now_ms).map_err(|error| match error {
        LetReadError::NoSuchRoom => format!("there is no room {room}"),
        LetReadError::NotOwner => format!("{owner} is not an owner of {room}; only an owner decides which service reads it"),
        LetReadError::NotInRoom => format!("the service {name} is not in {room}; put it there first with service-join"),
        LetReadError::Durable(error) => format!("the room store refused: {error:?}"),
    })?;
    if changed {
        let done = format!("the service {name} {} {room}", if on { "may read" } else { "may no longer read" });
        record.operator(&done, &["service.read", name, room, if on { "on" } else { "off" }, "by", owner])?;
    }
    Ok(changed)
}

/// Let the service `name` post in `room`, or only suggest messages there, in the name of `owner`, who must be an owner there
/// (task T555). The room gets a line that says it. `Ok(false)` when it was so already.
pub fn posting<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    room: &str,
    owner: &str,
    on: bool,
) -> Result<bool, String> {
    if !accounts.service(name).is_some_and(|account| !account.removed) {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let changed = rooms.let_service_post(room, owner, &service::address(name), on, record.now_ms).map_err(|error| match error {
        MemberError::NoSuchRoom => format!("there is no room {room}"),
        MemberError::Fixed => format!("{room} is a conversation of the people in it, where this cannot be said"),
        MemberError::NotAllowed => format!("{owner} is not an owner of {room}; only an owner decides which service posts there"),
        other => format!("the room store refused: {other:?}"),
    })?;
    if changed {
        let done = format!("the service {name} {} {room}", if on { "may post in" } else { "may only suggest messages in" });
        record.operator(&done, &["service.post", name, room, if on { "on" } else { "off" }, "by", owner])?;
    }
    Ok(changed)
}

/// Let people write to the service `name` directly, or no longer (task T552). `Ok(false)` when it was so already.
pub fn direct<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, name: &str, on: bool) -> Result<bool, String> {
    let changed = accounts.set_service_direct(name, on).map_err(|error| explain(name, &error))?;
    if changed {
        let done = format!("people {} write to the service {name}", if on { "may" } else { "may no longer" });
        record.operator(&done, &["service.direct", name, if on { "on" } else { "off" }])?;
    }
    Ok(changed)
}

/// Let the service `name` read rooms it is not in, or no longer (task T554). `Ok(false)` when it was so already.
pub fn look<L: AppendLog>(accounts: &mut AccountStore<L>, record: Record<'_>, name: &str, on: bool) -> Result<bool, String> {
    let changed = accounts.set_service_looks(name, on).map_err(|error| explain(name, &error))?;
    if changed {
        let done = format!("the service {name} {} read rooms it is not in", if on { "may" } else { "may no longer" });
        record.operator(&done, &["service.look", name, if on { "on" } else { "off" }])?;
    }
    Ok(changed)
}

/// Make the room in which the service `name` will post its notices for `person` under `room_name`, before the first one,
/// and with `pin` put it at the top of their list (task T519). Returns the sentence that says what is so now.
pub fn notice_room<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    person: &str,
    room_name: &str,
    pin: bool,
) -> Result<String, String> {
    if !accounts.service(name).is_some_and(|account| !account.removed) {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let known = Accounts { store: accounts, authorizer: true };
    let ahead = rooms.notice_room_ahead(&service::address(name), person, room_name, pin, &known).map_err(|error| match error {
        NoticeError::BadName(_) => format!("{room_name:?} cannot be the name of a room"),
        NoticeError::NoSuchPerson => format!("nobody here has the address {person}; invite them or name them with person-add first"),
        NoticeError::TooManyRooms => format!("the service {name} has {MAX_NOTICE_ROOMS} rooms for {person} already, the most there can be"),
        other => format!("the room store refused: {other:?}"),
    })?;
    let Some(Ahead { room, made, pinned }) = ahead else {
        return Ok(format!("{person} has left that room. The next notice makes a new one."));
    };
    let done = match (made, pinned) {
        (true, true) => format!("made {room} for {person} and pinned it"),
        (true, false) => format!("made {room} for {person}"),
        (false, true) => format!("{room} was there for {person}; pinned it"),
        (false, false) => return Ok(format!("{room} was there for {person}. Nothing changed.")),
    };
    let mut parts = vec!["service.notice-room", name, &room, "for", person];
    parts.extend(pinned.then_some("pinned"));
    record.operator(&done, &parts)?;
    Ok(format!("{}{}.", done[..1].to_uppercase(), &done[1..]))
}

/// The rooms the service `name` is in, as the lines `service-rooms` prints (task T622b): `room TAB what it may do TAB
/// one of its owners TAB the room's name`, as many as fit in `budget` bytes, and then how many did not. The room's short
/// name and an owner are what the other service commands ask for, also for a room the service made for a person.
pub fn rooms_of<L: AppendLog>(accounts: &AccountStore<L>, rooms: &DurableServer, name: &str, budget: usize) -> Result<String, String> {
    if accounts.service(name).is_none() {
        return Err(explain(name, &StoreError::NoSuchService));
    }
    let line = |found: &crewcraft_server_core::service_reads::ServiceRoom| {
        let members = rooms.server().room(&found.slug).map(|room| room.members()).unwrap_or_default();
        let owner = members.into_iter().find(|(_, role)| *role == Role::Owner).map(|(owner, _)| owner).unwrap_or_default();
        let reads = match (found.reads, found.posts) {
            (true, true) => "reads",
            (false, true) => "posts",
            (true, false) => "reads, suggests",
            (false, false) => "suggests",
        };
        format!("{}\t{reads}\t{owner}\t{}\n", found.slug, rooms.server().room_name(&found.slug).unwrap_or_default())
    };
    Ok(fitting(&rooms.service_rooms(&service::address(name)).iter().map(line).collect::<Vec<_>>(), budget))
}

/// Why the room store refused, in words for the operator. `absent` says who was not in the room.
fn explain_room(absent: &str, name: &str, room: &str, owner: &str, error: &DurableError) -> String {
    match error {
        DurableError::Server(ServerError::NoSuchRoom) => format!("there is no room {room}"),
        DurableError::Server(ServerError::Service(ServiceError::Room(RoomError::NotMember))) => absent.to_owned(),
        DurableError::Server(ServerError::Service(ServiceError::Room(RoomError::AlreadyMember))) => {
            format!("the service {name} is already in {room}")
        }
        DurableError::Server(ServerError::Service(ServiceError::Room(RoomError::Forbidden) | ServiceError::NotAllowed)) => {
            format!("{owner} may not change who is in {room}")
        }
        other => format!("the room store refused: {other:?}"),
    }
}

/// A service's devices as the lines `service-devices` prints, `number TAB live or revoked TAB name`: as many as fit in
/// `budget` bytes, and then how many did not.
pub fn device_lines(devices: &[ServiceDevice], budget: usize) -> String {
    let line = |device: &ServiceDevice| format!("{}\t{}\t{}\n", device.id, if device.revoked { "revoked" } else { "live" }, device.name);
    fitting(&devices.iter().map(line).collect::<Vec<_>>(), budget)
}

/// As many of `lines` as fit in `budget` bytes, and then how many did not.
pub(crate) fn fitting(lines: &[String], budget: usize) -> String {
    let mut text = String::new();
    for (shown, line) in lines.iter().enumerate() {
        if text.len() + line.len() > budget {
            text.push_str(&format!("{} more not shown\n", lines.len() - shown));
            break;
        }
        text.push_str(line);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{ServiceDevice, device_lines};

    #[test]
    fn device_lines_that_do_not_fit_are_counted_instead_of_shown() {
        let devices: Vec<_> = (1..=5).map(|id| ServiceDevice { id, name: format!("host-{id}"), revoked: id == 2 }).collect();
        let all = device_lines(&devices, usize::MAX);
        assert_eq!(all.lines().count(), 5);
        assert!(all.starts_with("1\tlive\thost-1\n2\trevoked\thost-2\n"), "{all}");
        let first = "1\tlive\thost-1\n";
        assert_eq!(device_lines(&devices, first.len()), format!("{first}4 more not shown\n"), "a line fits when it ends exactly at the budget");
        assert_eq!(device_lines(&devices, first.len() - 1), "5 more not shown\n");
        assert_eq!(device_lines(&[], 0), "");
    }
}
