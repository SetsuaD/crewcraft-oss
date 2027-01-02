//! Looking after the people and rooms of a server from the app (docs/SERVER.md, tasks T572 to T574, T639, T654, T656 and T657), announced by `more::ADMINISTRATION` to the
//! administrators of the server and to nobody else.
//!
//! Owns: `AdminAct`, `Listed`, `Standing`, `Invitation`, `AdminAnswer` and their codec. Used by: `request` (the request), the
//! server's device session (which answers it) and the client.
//!
//! - request `Administer` (`request::ADMINISTER`, tag 126): `u8 what`, then
//!   1 people: `str contains | str after`; the people whose address contains that, those after an address
//!   2 devices, 3 add, 4 invite, 6 start over: `str person`
//!   5 remove a device: `str person | u64 number`
//!   7 somebody leaves (task T573): `str person | str successor (empty: nobody named) | u8 do`, 0 to only say what that means
//!   8 rooms (task T574): `str contains | str after`; the rooms whose name, or the address of somebody in them, contains that,
//!   those after the short name `after`
//!   9 who is in a room: `str room`
//!   10 change somebody in a room: `str room | str person | u8 change | u8 seen`, as `members` has them; only 2 to 5
//!   11 how long messages are kept (task T639, only with `more::KEEPING`): `str room (empty: the whole server)`
//!   12 keep them for another time (likewise): `str room (empty: the whole server) | u32 period | u8 do`, the period as
//!   `keeping` has it, 0 to only say what would be so
//!   13 how the apps look (task T654, only with `more::SERVER_LOOK`): what to do, as `server_look` has it
//!   14 what people may do (task T656, only with `more::RULES`): what to do, as `rules` has it
//!   15 groups of people (task T657, only with `more::GROUP_CHANGES`): what to do, as `people_groups` has it
//! - answered `Ok { cursor }`: for 3, 5, 6 and 10 how much changed. For 2 a devices frame follows (`devices`, tag 157). For the
//!   others the administration frame follows: `u8 197 | u32 id | u8 what`, then
//!   1 people, by address: `u8 more | u16 n | n x (str address | u8 standing | u16 devices | u8 roles)`, standing 1 to 3 as
//!   `Standing` has them, roles 1 moderator and 2 administrator
//!   4 an invitation: `str code | u64 expires_ms | u8 organization`
//!   7 what it means: `u32 devices | u32 rooms | u32 conversations | u8 more | u16 n | n x (str room | str owner) | u16 k | k x str
//!   room`, as `Farewell` has them
//!   11 how long messages are kept: `u32 the server's period | u32 the room's | u32 messages older than that`, as `Kept` has them
//!   13 how the apps look: as `server_look` has it
//!   14 what people may do: as `rules` has it
//!   15 groups of people: as `people_groups` has it
//!   8 rooms, by short name: `u8 more | u16 n | n x (str short name | str name | u32 people | u8 archived | str owner)`, the
//!   owner empty when nobody who can sign in owns it
//!   9 who is in it, by address: `u8 more | u16 n | n x (str address | u8 role)`

use crate::keeping::{Keep, Kept, read_keep, write_keep};
use crate::members::{MAX_LISTED_MEMBERS, MemberChange, MemberRole};
use crate::message::{CodecError, MAX_NAME};
use crate::new_room::MAX_ROOM_NAME;
use crate::people_groups::{GroupAct, GroupsNow, read_group_act, read_groups_now, write_group_act, write_groups_now};
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};
use crate::rules::{RuleAct, RulesNow, read_rule_act, read_rules_now, write_rule_act, write_rules_now};
use crate::server_look::{LookAct, LookNow, read_look_act, read_look_now, write_look_act, write_look_now};

/// The first byte of an administration frame.
pub const ADMINISTRATION_TAG: u8 = 197;
/// The most people, or rooms, one frame lists.
pub const MAX_LISTED: usize = 50;
/// The longest part of an address or a name to look for, in bytes.
pub const MAX_CONTAINS: usize = 200;
/// The most rooms a farewell names of each kind.
pub const MAX_NAMED: usize = 100;
/// The longest enrollment code as text, in bytes.
pub const MAX_CODE: usize = 128;

const MODERATOR: u8 = 1;
const ADMINISTRATOR: u8 = 2;

/// What an administrator asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminAct {
    /// The people whose address contains some text, those after the address `after`.
    People { contains: String, after: String },
    /// The devices of a person that can still connect.
    Devices { person: String },
    /// Name somebody who is to come: others can write to them from now on.
    Add { person: String },
    /// An invitation for a device of theirs. It takes the place of one that was not used.
    Invite { person: String },
    /// Never let a device in again.
    RemoveDevice { person: String, device: u64 },
    /// Remove all their devices and forget how they sign in: only a new invitation lets them in again.
    StartOver { person: String },
    /// They left: what `StartOver` does, and they are out of every room whose people can change. A room they own alone goes to
    /// `successor`, when that is not empty and they are in it, otherwise to somebody else there. Unless `now`, nothing changes
    /// and the answer says what would be so.
    Leaves { person: String, successor: String, now: bool },
    /// The rooms whose name, or the address of somebody in them, contains some text, those after the room `after`. Direct
    /// messages, people's own notes and imported archives are not among them.
    Rooms { contains: String, after: String },
    /// Who is in a room of that list.
    RoomPeople { room: String },
    /// Take `person` out of a room, or give them another role there, when they still have the role `seen`.
    RoomMember { room: String, person: String, change: MemberChange, seen: MemberRole },
    /// How long messages are kept: in a room of that list, or with an empty `room` on the whole server.
    Kept { room: String },
    /// Keep them that long. Unless `now`, nothing changes and the answer says what would be so.
    KeepFor { room: String, keep: Keep, now: bool },
    /// How the apps of everybody look (task T654): how it is, or what to change. The answer says how it is then.
    Look(LookAct),
    /// What people may do (task T656): how it is, or the rule to change. The answer says how it is then.
    Rules(RuleAct),
    /// The groups of people (task T657): what there is, or whom to put in one or take out. The answer says how it is then.
    Groups(GroupAct),
}

/// How far somebody is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Added or invited, and not signed in yet.
    ToCome,
    /// They have an account and a device.
    Active,
    /// They have an account and no device that can connect.
    NoDevice,
}

/// Somebody on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub address: String,
    pub standing: Standing,
    pub devices: u16,
    pub moderator: bool,
    pub administrator: bool,
}

/// What lets one device in. Whoever has the code can use it, so it is never part of a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: String,
    pub expires_ms: u64,
    /// The person signs in through their organization.
    pub organization: bool,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation").field("expires_ms", &self.expires_ms).finish_non_exhaustive()
    }
}

/// What it means that somebody leaves, or meant.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Farewell {
    /// Devices that stop working.
    pub devices: u32,
    /// Rooms they are taken out of.
    pub rooms: u32,
    /// Direct messages, their notes and archives, which stay as they are.
    pub conversations: u32,
    /// Rooms with another owner, by what the room is called, and that person's address.
    pub handed: Vec<(String, String)>,
    /// Rooms they still own, because nobody else there can become the owner.
    pub kept: Vec<String>,
    /// There are more of these rooms than are named.
    pub more: bool,
}

/// A room of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedRoom {
    /// Its short name, which stays the same.
    pub room: String,
    /// What it is called, a channel with its team.
    pub name: String,
    pub people: u32,
    pub archived: bool,
    /// The first owner who can sign in; empty when there is none.
    pub owner: String,
}

/// What the administration frame carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminAnswer {
    People { people: Vec<Listed>, more: bool },
    Invitation(Invitation),
    Farewell(Farewell),
    Rooms { rooms: Vec<ListedRoom>, more: bool },
    RoomPeople { people: Vec<(String, MemberRole)>, more: bool },
    Kept(Kept),
    Look(LookNow),
    Rules(RulesNow),
    Groups(GroupsNow),
}

pub(crate) fn write_act(out: &mut Vec<u8>, act: &AdminAct) -> Result<(), CodecError> {
    let (what, person) = match act {
        AdminAct::Look(look) => {
            out.push(13);
            return write_look_act(out, look);
        }
        AdminAct::Rules(act) => {
            out.push(14);
            return write_rule_act(out, act);
        }
        AdminAct::Groups(act) => {
            out.push(15);
            return write_group_act(out, act);
        }
        AdminAct::People { contains, after } => {
            out.push(1);
            write_str(out, contains, 0, MAX_CONTAINS)?;
            return write_str(out, after, 0, MAX_AUTHOR);
        }
        AdminAct::Devices { person } => (2, person),
        AdminAct::Add { person } => (3, person),
        AdminAct::Invite { person } => (4, person),
        AdminAct::RemoveDevice { person, .. } => (5, person),
        AdminAct::StartOver { person } => (6, person),
        AdminAct::Leaves { person, .. } => (7, person),
        AdminAct::Rooms { contains, after } => {
            out.push(8);
            write_str(out, contains, 0, MAX_CONTAINS)?;
            return write_str(out, after, 0, MAX_NAME);
        }
        AdminAct::RoomPeople { room } => {
            out.push(9);
            return write_str(out, room, 1, MAX_NAME);
        }
        AdminAct::RoomMember { room, person, change, seen } => {
            if !changes_somebody(*change) {
                return Err(CodecError::BadKind(change.code()));
            }
            out.push(10);
            write_str(out, room, 1, MAX_NAME)?;
            write_str(out, person, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&[change.code(), seen.code()]);
            return Ok(());
        }
        AdminAct::Kept { room } => {
            out.push(11);
            return write_str(out, room, 0, MAX_NAME);
        }
        AdminAct::KeepFor { room, keep, now } => {
            out.push(12);
            write_str(out, room, 0, MAX_NAME)?;
            write_keep(out, *keep)?;
            out.push(u8::from(*now));
            return Ok(());
        }
    };
    out.push(what);
    write_str(out, person, 1, MAX_AUTHOR)?;
    match act {
        AdminAct::RemoveDevice { device, .. } => out.extend_from_slice(&device.to_be_bytes()),
        AdminAct::Leaves { successor, now, .. } => {
            write_str(out, successor, 0, MAX_AUTHOR)?;
            out.push(u8::from(*now));
        }
        _ => {}
    }
    Ok(())
}

/// Whether an administrator can make this change: to somebody who is in the room, nothing that puts anybody in it.
fn changes_somebody(change: MemberChange) -> bool {
    matches!(change, MemberChange::Remove | MemberChange::MakeMember | MemberChange::MakeAdmin | MemberChange::MakeOwner)
}

fn read_role(bytes: &[u8], pos: &mut usize) -> Result<MemberRole, CodecError> {
    let [code] = read_array::<1>(bytes, pos)?;
    MemberRole::from_code(code).ok_or(CodecError::BadKind(code))
}

pub(crate) fn read_act(bytes: &[u8], pos: &mut usize) -> Result<AdminAct, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    if what == 1 {
        return Ok(AdminAct::People { contains: read_string(bytes, pos, 0, MAX_CONTAINS)?, after: read_string(bytes, pos, 0, MAX_AUTHOR)? });
    }
    match what {
        2..=7 => {}
        8 => return Ok(AdminAct::Rooms { contains: read_string(bytes, pos, 0, MAX_CONTAINS)?, after: read_string(bytes, pos, 0, MAX_NAME)? }),
        9 => return Ok(AdminAct::RoomPeople { room: read_string(bytes, pos, 1, MAX_NAME)? }),
        10 => {
            let (room, person) = (read_string(bytes, pos, 1, MAX_NAME)?, read_string(bytes, pos, 1, MAX_AUTHOR)?);
            let [code] = read_array::<1>(bytes, pos)?;
            let change = MemberChange::from_code(code).filter(|change| changes_somebody(*change)).ok_or(CodecError::BadKind(code))?;
            return Ok(AdminAct::RoomMember { room, person, change, seen: read_role(bytes, pos)? });
        }
        11 => return Ok(AdminAct::Kept { room: read_string(bytes, pos, 0, MAX_NAME)? }),
        12 => {
            let room = read_string(bytes, pos, 0, MAX_NAME)?;
            return Ok(AdminAct::KeepFor { room, keep: read_keep(bytes, pos)?, now: read_bool(bytes, pos)? });
        }
        13 => return read_look_act(bytes, pos).map(AdminAct::Look),
        14 => return read_rule_act(bytes, pos).map(AdminAct::Rules),
        15 => return read_group_act(bytes, pos).map(AdminAct::Groups),
        _ => return Err(CodecError::BadKind(what)),
    }
    let person = read_string(bytes, pos, 1, MAX_AUTHOR)?;
    Ok(match what {
        2 => AdminAct::Devices { person },
        3 => AdminAct::Add { person },
        4 => AdminAct::Invite { person },
        5 => AdminAct::RemoveDevice { person, device: read_u64(bytes, pos)? },
        6 => AdminAct::StartOver { person },
        _ => AdminAct::Leaves { person, successor: read_string(bytes, pos, 0, MAX_AUTHOR)?, now: read_bool(bytes, pos)? },
    })
}

/// Encode the administration frame answering request `id`.
pub fn encode_administration(id: u32, answer: &AdminAnswer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![ADMINISTRATION_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    match answer {
        AdminAnswer::People { people, more } => {
            out.extend_from_slice(&[1, u8::from(*more)]);
            let count = Some(people.len()).filter(|count| *count <= MAX_LISTED).and_then(|count| u16::try_from(count).ok());
            out.extend_from_slice(&count.ok_or(CodecError::FieldLength)?.to_be_bytes());
            for one in people {
                write_str(&mut out, &one.address, 1, MAX_AUTHOR)?;
                out.push(match one.standing {
                    Standing::ToCome => 1,
                    Standing::Active => 2,
                    Standing::NoDevice => 3,
                });
                out.extend_from_slice(&one.devices.to_be_bytes());
                out.push(if one.moderator { MODERATOR } else { 0 } | if one.administrator { ADMINISTRATOR } else { 0 });
            }
        }
        AdminAnswer::Invitation(invitation) => {
            out.push(4);
            write_str(&mut out, &invitation.code, 1, MAX_CODE)?;
            out.extend_from_slice(&invitation.expires_ms.to_be_bytes());
            out.push(u8::from(invitation.organization));
        }
        AdminAnswer::Farewell(farewell) => {
            out.push(7);
            for count in [farewell.devices, farewell.rooms, farewell.conversations] {
                out.extend_from_slice(&count.to_be_bytes());
            }
            out.push(u8::from(farewell.more));
            write_count(&mut out, farewell.handed.len(), MAX_NAMED)?;
            for (room, owner) in &farewell.handed {
                write_str(&mut out, room, 0, MAX_ROOM_NAME)?;
                write_str(&mut out, owner, 1, MAX_AUTHOR)?;
            }
            write_count(&mut out, farewell.kept.len(), MAX_NAMED)?;
            for room in &farewell.kept {
                write_str(&mut out, room, 0, MAX_ROOM_NAME)?;
            }
        }
        AdminAnswer::Rooms { rooms, more } => {
            out.extend_from_slice(&[8, u8::from(*more)]);
            write_count(&mut out, rooms.len(), MAX_LISTED)?;
            for one in rooms {
                write_str(&mut out, &one.room, 1, MAX_NAME)?;
                write_str(&mut out, &one.name, 0, MAX_ROOM_NAME)?;
                out.extend_from_slice(&one.people.to_be_bytes());
                out.push(u8::from(one.archived));
                write_str(&mut out, &one.owner, 0, MAX_AUTHOR)?;
            }
        }
        AdminAnswer::RoomPeople { people, more } => {
            out.extend_from_slice(&[9, u8::from(*more)]);
            write_count(&mut out, people.len(), MAX_LISTED_MEMBERS)?;
            for (person, role) in people {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
                out.push(role.code());
            }
        }
        AdminAnswer::Kept(kept) => {
            if kept.server == Keep::AsServer {
                return Err(CodecError::FieldLength);
            }
            out.push(11);
            write_keep(&mut out, kept.server)?;
            write_keep(&mut out, kept.room)?;
            out.extend_from_slice(&kept.older.to_be_bytes());
        }
        AdminAnswer::Look(now) => {
            out.push(13);
            write_look_now(&mut out, now)?;
        }
        AdminAnswer::Rules(now) => {
            out.push(14);
            write_rules_now(&mut out, now)?;
        }
        AdminAnswer::Groups(now) => {
            out.push(15);
            write_groups_now(&mut out, now)?;
        }
    }
    Ok(out)
}

pub(crate) fn write_count(out: &mut Vec<u8>, count: usize, most: usize) -> Result<(), CodecError> {
    let count = Some(count).filter(|count| *count <= most).and_then(|count| u16::try_from(count).ok());
    out.extend_from_slice(&count.ok_or(CodecError::FieldLength)?.to_be_bytes());
    Ok(())
}

/// As many as the frame says follow, at most `most`, each read with `one`.
pub(crate) fn read_named<T>(
    bytes: &[u8],
    pos: &mut usize,
    most: usize,
    one: impl Fn(&mut usize) -> Result<T, CodecError>,
) -> Result<Vec<T>, CodecError> {
    let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, pos)?));
    if count > most {
        return Err(CodecError::FieldLength);
    }
    (0..count).map(|_| one(pos)).collect()
}

/// Decode exactly one administration frame, and the id of the request it answers.
pub fn decode_administration(bytes: &[u8]) -> Result<(u32, AdminAnswer), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != ADMINISTRATION_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let answer = match read_array::<1>(bytes, &mut pos)? {
        [1] => {
            let more = read_bool(bytes, &mut pos)?;
            let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?));
            if count > MAX_LISTED {
                return Err(CodecError::FieldLength);
            }
            let mut people = Vec::new();
            for _ in 0..count {
                let address = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
                let standing = match read_array::<1>(bytes, &mut pos)? {
                    [1] => Standing::ToCome,
                    [2] => Standing::Active,
                    [3] => Standing::NoDevice,
                    [other] => return Err(CodecError::BadKind(other)),
                };
                let devices = u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?);
                let [roles] = read_array::<1>(bytes, &mut pos)?;
                if roles & !(MODERATOR | ADMINISTRATOR) != 0 {
                    return Err(CodecError::BadKind(roles));
                }
                people.push(Listed { address, standing, devices, moderator: roles & MODERATOR != 0, administrator: roles & ADMINISTRATOR != 0 });
            }
            AdminAnswer::People { people, more }
        }
        [4] => AdminAnswer::Invitation(Invitation {
            code: read_string(bytes, &mut pos, 1, MAX_CODE)?,
            expires_ms: read_u64(bytes, &mut pos)?,
            organization: read_bool(bytes, &mut pos)?,
        }),
        [7] => AdminAnswer::Farewell(Farewell {
            devices: read_u32(bytes, &mut pos)?,
            rooms: read_u32(bytes, &mut pos)?,
            conversations: read_u32(bytes, &mut pos)?,
            more: read_bool(bytes, &mut pos)?,
            handed: read_named(bytes, &mut pos, MAX_NAMED, |pos| {
                Ok((read_string(bytes, pos, 0, MAX_ROOM_NAME)?, read_string(bytes, pos, 1, MAX_AUTHOR)?))
            })?,
            kept: read_named(bytes, &mut pos, MAX_NAMED, |pos| read_string(bytes, pos, 0, MAX_ROOM_NAME))?,
        }),
        [8] => {
            let more = read_bool(bytes, &mut pos)?;
            let one = |pos: &mut usize| {
                Ok(ListedRoom {
                    room: read_string(bytes, pos, 1, MAX_NAME)?,
                    name: read_string(bytes, pos, 0, MAX_ROOM_NAME)?,
                    people: read_u32(bytes, pos)?,
                    archived: read_bool(bytes, pos)?,
                    owner: read_string(bytes, pos, 0, MAX_AUTHOR)?,
                })
            };
            AdminAnswer::Rooms { rooms: read_named(bytes, &mut pos, MAX_LISTED, one)?, more }
        }
        [9] => {
            let more = read_bool(bytes, &mut pos)?;
            let one = |pos: &mut usize| Ok((read_string(bytes, pos, 1, MAX_AUTHOR)?, read_role(bytes, pos)?));
            AdminAnswer::RoomPeople { people: read_named(bytes, &mut pos, MAX_LISTED_MEMBERS, one)?, more }
        }
        [11] => {
            let server = Some(read_keep(bytes, &mut pos)?).filter(|keep| *keep != Keep::AsServer).ok_or(CodecError::FieldLength)?;
            AdminAnswer::Kept(Kept { server, room: read_keep(bytes, &mut pos)?, older: read_u32(bytes, &mut pos)? })
        }
        [13] => AdminAnswer::Look(read_look_now(bytes, &mut pos)?),
        [14] => AdminAnswer::Rules(read_rules_now(bytes, &mut pos)?),
        [15] => AdminAnswer::Groups(read_groups_now(bytes, &mut pos)?),
        [other] => return Err(CodecError::BadKind(other)),
    };
    if pos == bytes.len() { Ok((id, answer)) } else { Err(CodecError::TrailingBytes) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};
    use crate::rules::{Doing, Who};
    use crate::server_look::{Colors, ListedTheme, LookSettings, MAX_THEMES};

    fn settings() -> LookSettings {
        LookSettings { colors: Colors::Dark, organization: Some("Example Org".into()), theme: Some("example-org".into()) }
    }

    #[test]
    fn what_an_administrator_asks_survives_the_wire_and_is_not_read_when_cut() {
        let person = || "ana@example.org".to_owned();
        let acts = [
            AdminAct::People { contains: "an".into(), after: person() },
            AdminAct::Devices { person: person() },
            AdminAct::Add { person: person() },
            AdminAct::Invite { person: person() },
            AdminAct::RemoveDevice { person: person(), device: 7 },
            AdminAct::StartOver { person: person() },
            AdminAct::Leaves { person: person(), successor: "bo@example.org".into(), now: true },
            AdminAct::Leaves { person: person(), successor: String::new(), now: false },
            AdminAct::Rooms { contains: "gate".into(), after: "gate-2".into() },
            AdminAct::RoomPeople { room: "gate".into() },
            AdminAct::RoomMember { room: "gate".into(), person: person(), change: MemberChange::MakeOwner, seen: MemberRole::Member },
            AdminAct::Kept { room: String::new() },
            AdminAct::KeepFor { room: "gate".into(), keep: Keep::AsServer, now: false },
            AdminAct::KeepFor { room: String::new(), keep: Keep::Days(90), now: true },
            AdminAct::Look(LookAct::Read),
            AdminAct::Look(LookAct::Set(settings())),
            AdminAct::Look(LookAct::Set(LookSettings::default())),
            AdminAct::Look(LookAct::Add { file: vec![7; 300], groups: vec!["kitchen".into(), "night-shift".into()] }),
            AdminAct::Look(LookAct::For { theme: "example-org".into(), groups: Vec::new() }),
            AdminAct::Look(LookAct::Remove { theme: "example-org".into() }),
            AdminAct::Look(LookAct::Logo(Some(vec![7; 300]))),
            AdminAct::Look(LookAct::Logo(None)),
            AdminAct::Rules(RuleAct::Read { person: None }),
            AdminAct::Rules(RuleAct::Read { person: Some(person()) }),
            AdminAct::Rules(RuleAct::Set { doing: Doing::CreateRooms, who: Who::Only(vec!["kitchen".into(), "night-shift".into()]) }),
            AdminAct::Rules(RuleAct::Set { doing: Doing::SendFiles, who: Who::Everybody }),
            AdminAct::Groups(GroupAct::Read { group: None }),
            AdminAct::Groups(GroupAct::Read { group: Some("kitchen".into()) }),
            AdminAct::Groups(GroupAct::PutIn { group: "kitchen".into(), person: person() }),
            AdminAct::Groups(GroupAct::TakeOut { group: "kitchen".into(), person: person() }),
        ];
        for act in acts {
            let bytes = encode_request(5, &Request::Administer(act.clone())).unwrap();
            assert_eq!(decode_request(&bytes), Ok((5, Request::Administer(act))));
            for cut in 0..bytes.len() {
                assert!(decode_request(&bytes[..cut]).is_err(), "{cut}");
            }
        }
        for what in [0, 16] {
            let mut bytes = encode_request(5, &Request::Administer(AdminAct::Add { person: person() })).unwrap();
            bytes[5] = what;
            assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(what)));
        }
        // Nobody is put in a room this way.
        let act = |change| Request::Administer(AdminAct::RoomMember { room: "gate".into(), person: person(), change, seen: MemberRole::Guest });
        let mut bytes = encode_request(5, &act(MemberChange::Remove)).unwrap();
        let at = bytes.len() - 2;
        for change in [MemberChange::Add, MemberChange::AllowPosts] {
            assert_eq!(encode_request(5, &act(change)), Err(CodecError::BadKind(change.code())));
            bytes[at] = change.code();
            assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(change.code())));
        }
    }

    #[test]
    fn an_administration_frame_survives_the_wire_and_nothing_else_is_one() {
        let one = |n: usize, standing, moderator, administrator| Listed {
            address: format!("p{n}@example.org"),
            standing,
            devices: n as u16,
            moderator,
            administrator,
        };
        let people = vec![one(0, Standing::ToCome, false, false), one(1, Standing::Active, true, false), one(2, Standing::NoDevice, true, true)];
        let invitation = Invitation { code: "CC1-SECRET".into(), expires_ms: 9, organization: true };
        assert!(!format!("{invitation:?}").contains("SECRET"));
        let farewell = Farewell {
            devices: 2,
            rooms: 3,
            conversations: 4,
            handed: vec![("Gate".into(), "bo@example.org".into())],
            kept: vec!["Alone".into(), String::new()],
            more: true,
        };
        let too_many = AdminAnswer::Farewell(Farewell { kept: vec![String::new(); MAX_NAMED + 1], ..farewell.clone() });
        assert_eq!(encode_administration(1, &too_many), Err(CodecError::FieldLength));
        let room = |owner: &str| ListedRoom { room: "gate".into(), name: "Site: Gate".into(), people: 4, archived: true, owner: owner.into() };
        let too_many = AdminAnswer::Rooms { rooms: vec![room(""); MAX_LISTED + 1], more: false };
        assert_eq!(encode_administration(1, &too_many), Err(CodecError::FieldLength));
        let theme = ListedTheme { id: "example-org".into(), name: "Example".into(), version: "1.0.0".into(), groups: vec!["kitchen".into()] };
        let too_many = AdminAnswer::Look(LookNow { themes: vec![theme.clone(); MAX_THEMES + 1], ..LookNow::default() });
        assert_eq!(encode_administration(1, &too_many), Err(CodecError::FieldLength));
        let members = vec![("ana@example.org".to_owned(), MemberRole::Owner), ("bo@example.org".to_owned(), MemberRole::Guest)];
        let rules = RulesNow {
            rules: vec![(Doing::StartCalls, Who::Except(vec!["kitchen".into()])), (Doing::SendFiles, Who::Only(Vec::new()))],
            groups: vec!["kitchen".into(), "night-shift".into()],
            theirs: vec!["kitchen".into()],
        };
        let answers = [
            AdminAnswer::Rules(rules),
            AdminAnswer::Groups(GroupsNow::All(vec![("kitchen".into(), 2), ("night-shift".into(), 1000)])),
            AdminAnswer::Groups(GroupsNow::One { group: "kitchen".into(), people: vec!["ana@example.org".into(), "bo@example.org".into()] }),
            AdminAnswer::People { people: people.clone(), more: true },
            AdminAnswer::Invitation(invitation),
            AdminAnswer::Farewell(farewell),
            AdminAnswer::Rooms { rooms: vec![room(""), room("ana@example.org")], more: true },
            AdminAnswer::RoomPeople { people: members, more: false },
            AdminAnswer::Kept(Kept { server: Keep::Forever, room: Keep::Days(30), older: 7 }),
            AdminAnswer::Look(LookNow::default()),
            AdminAnswer::Look(LookNow {
                settings: settings(),
                themes: vec![theme; MAX_THEMES],
                groups: vec!["kitchen".into(), "night-shift".into()],
                logo: Some(vec![1, 2]),
            }),
        ];
        for answer in answers {
            let bytes = encode_administration(9, &answer).unwrap();
            assert_eq!(decode_administration(&bytes), Ok((9, answer)));
            for cut in 0..bytes.len() {
                assert!(decode_administration(&bytes[..cut]).is_err(), "{cut}");
            }
            assert_eq!(decode_administration(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        assert_eq!(decode_administration(&[1]), Err(CodecError::BadKind(1)));
        let many = AdminAnswer::People { people: vec![people[0].clone(); MAX_LISTED + 1], more: false };
        assert_eq!(encode_administration(1, &many), Err(CodecError::FieldLength));
        let mut role = encode_administration(1, &AdminAnswer::People { people: people[..1].to_vec(), more: false }).unwrap();
        *role.last_mut().unwrap() = 4;
        assert_eq!(decode_administration(&role), Err(CodecError::BadKind(4)));
    }
}
