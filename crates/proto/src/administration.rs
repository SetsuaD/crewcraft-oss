//! Looking after the people of a server from the app (docs/SERVER.md, task T572), announced by `more::ADMINISTRATION` to the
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
//! - answered `Ok { cursor }`: for 3, 5 and 6 how much changed. For 2 a devices frame follows (`devices`, tag 157). For 1, 4 and
//!   7 the administration frame follows: `u8 197 | u32 id | u8 what`, then
//!   1 people, by address: `u8 more | u16 n | n x (str address | u8 standing | u16 devices | u8 roles)`, standing 1 to 3 as
//!   `Standing` has them, roles 1 moderator and 2 administrator
//!   4 an invitation: `str code | u64 expires_ms | u8 organization`
//!   7 what it means: `u32 devices | u32 rooms | u32 conversations | u8 more | u16 n | n x (str room | str owner) | u16 k | k x str
//!   room`, as `Farewell` has them

use crate::message::CodecError;
use crate::new_room::MAX_ROOM_NAME;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of an administration frame.
pub const ADMINISTRATION_TAG: u8 = 197;
/// The most people one frame lists.
pub const MAX_LISTED: usize = 50;
/// The longest part of an address to look for, in bytes.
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

/// What the administration frame carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminAnswer {
    People { people: Vec<Listed>, more: bool },
    Invitation(Invitation),
    Farewell(Farewell),
}

pub(crate) fn write_act(out: &mut Vec<u8>, act: &AdminAct) -> Result<(), CodecError> {
    let (what, person) = match act {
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

pub(crate) fn read_act(bytes: &[u8], pos: &mut usize) -> Result<AdminAct, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    if what == 1 {
        return Ok(AdminAct::People { contains: read_string(bytes, pos, 0, MAX_CONTAINS)?, after: read_string(bytes, pos, 0, MAX_AUTHOR)? });
    }
    if !(2..=7).contains(&what) {
        return Err(CodecError::BadKind(what));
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
            write_count(&mut out, farewell.handed.len())?;
            for (room, owner) in &farewell.handed {
                write_str(&mut out, room, 0, MAX_ROOM_NAME)?;
                write_str(&mut out, owner, 1, MAX_AUTHOR)?;
            }
            write_count(&mut out, farewell.kept.len())?;
            for room in &farewell.kept {
                write_str(&mut out, room, 0, MAX_ROOM_NAME)?;
            }
        }
    }
    Ok(out)
}

fn write_count(out: &mut Vec<u8>, count: usize) -> Result<(), CodecError> {
    let count = Some(count).filter(|count| *count <= MAX_NAMED).and_then(|count| u16::try_from(count).ok());
    out.extend_from_slice(&count.ok_or(CodecError::FieldLength)?.to_be_bytes());
    Ok(())
}

/// As many as the frame says follow, each read with `one`.
fn read_named<T>(bytes: &[u8], pos: &mut usize, one: impl Fn(&mut usize) -> Result<T, CodecError>) -> Result<Vec<T>, CodecError> {
    let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, pos)?));
    if count > MAX_NAMED {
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
            handed: read_named(bytes, &mut pos, |pos| Ok((read_string(bytes, pos, 0, MAX_ROOM_NAME)?, read_string(bytes, pos, 1, MAX_AUTHOR)?)))?,
            kept: read_named(bytes, &mut pos, |pos| read_string(bytes, pos, 0, MAX_ROOM_NAME))?,
        }),
        [other] => return Err(CodecError::BadKind(other)),
    };
    if pos == bytes.len() { Ok((id, answer)) } else { Err(CodecError::TrailingBytes) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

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
        ];
        for act in acts {
            let bytes = encode_request(5, &Request::Administer(act.clone())).unwrap();
            assert_eq!(decode_request(&bytes), Ok((5, Request::Administer(act))));
            for cut in 0..bytes.len() {
                assert!(decode_request(&bytes[..cut]).is_err(), "{cut}");
            }
        }
        for what in [0, 8] {
            let mut bytes = encode_request(5, &Request::Administer(AdminAct::Add { person: person() })).unwrap();
            bytes[5] = what;
            assert_eq!(decode_request(&bytes), Err(CodecError::BadKind(what)));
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
        let answers =
            [AdminAnswer::People { people: people.clone(), more: true }, AdminAnswer::Invitation(invitation), AdminAnswer::Farewell(farewell)];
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
