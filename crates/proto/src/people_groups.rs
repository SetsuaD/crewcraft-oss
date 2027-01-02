//! Named groups of people, which a message can mention with one name (task T520), and how an administrator changes them (T657).
//!
//! Owns: the groups frame, announced by `more::GROUPS`, and `GroupAct` and `GroupsNow`, announced by `more::GROUP_CHANGES`.
//! Used by the server's connection and by the client's session. What a
//! group's name may be, and whom a mention of one names, is `mention`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ListGroups` (`request::LIST_GROUPS`, tag 98): `str room`. Answered `Ok { cursor }` with how many there are, and
//!   then one groups frame: `u8 tag (173) | u32 id | u16 n | n × (str name | u32 here | u8 mine (0 or 1))`, by name. `here` is
//!   how many of its people are in the room. A group nobody of is in the room is left out, so all the groups of the person
//!   who asks are there.
//! - what an administrator asks for (act 15 of request `Administer`): `u8 1 | str group (empty: all of them)` to read, or
//!   `u8 2 | str group | str person` to put somebody in one, which is made with its first person, or `u8 3 | str group |
//!   str person` to take somebody out of it. Answered (answer 15 of the administration frame) with how it is then: all of them,
//!   `u8 1 | u16 n | n × (str name | u32 people)`, or who is in the one it was about, `u8 2 | str name | u16 n | n × str
//!   address`. A group nobody is in is not there.

use crate::administration::{read_named, write_count};
use crate::mention::{MAX_NAME, is_group_name};
use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, write_str};

/// The first byte of a groups frame.
pub const GROUPS_TAG: u8 = 173;
/// The most groups a server has.
pub const MAX_GROUPS: usize = 256;
/// The most people in one group.
pub const MAX_GROUP_PEOPLE: usize = 1000;

/// What an administrator asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupAct {
    /// All groups with how many people each has, or who is in `group`.
    Read { group: Option<String> },
    /// Put `person` in `group`, which is made with its first person.
    PutIn { group: String, person: String },
    /// Take `person` out of `group`, which is gone with its last person.
    TakeOut { group: String, person: String },
}

/// How it is on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupsNow {
    /// Every group by name, and how many people are in it.
    All(Vec<(String, u32)>),
    /// Who is in `group`, by address; nobody when there is no such group.
    One { group: String, people: Vec<String> },
}

pub(crate) fn write_group_act(out: &mut Vec<u8>, act: &GroupAct) -> Result<(), CodecError> {
    let (what, group, person) = match act {
        GroupAct::Read { group } => {
            out.push(1);
            return write_str(out, group.as_deref().unwrap_or_default(), 0, MAX_NAME);
        }
        GroupAct::PutIn { group, person } => (2, group, person),
        GroupAct::TakeOut { group, person } => (3, group, person),
    };
    out.push(what);
    write_str(out, group, 1, MAX_NAME)?;
    write_str(out, person, 1, MAX_AUTHOR)
}

pub(crate) fn read_group_act(bytes: &[u8], pos: &mut usize) -> Result<GroupAct, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    if what == 1 {
        let group = Some(read_string(bytes, pos, 0, MAX_NAME)?).filter(|group| !group.is_empty());
        return Ok(GroupAct::Read { group });
    }
    if !matches!(what, 2 | 3) {
        return Err(CodecError::BadKind(what));
    }
    let (group, person) = (read_string(bytes, pos, 1, MAX_NAME)?, read_string(bytes, pos, 1, MAX_AUTHOR)?);
    Ok(if what == 2 { GroupAct::PutIn { group, person } } else { GroupAct::TakeOut { group, person } })
}

pub(crate) fn write_groups_now(out: &mut Vec<u8>, now: &GroupsNow) -> Result<(), CodecError> {
    match now {
        GroupsNow::All(groups) => {
            out.push(1);
            write_count(out, groups.len(), MAX_GROUPS)?;
            for (group, people) in groups {
                write_str(out, group, 1, MAX_NAME)?;
                out.extend_from_slice(&people.to_be_bytes());
            }
        }
        GroupsNow::One { group, people } => {
            out.push(2);
            write_str(out, group, 1, MAX_NAME)?;
            write_count(out, people.len(), MAX_GROUP_PEOPLE)?;
            for person in people {
                write_str(out, person, 1, MAX_AUTHOR)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn read_groups_now(bytes: &[u8], pos: &mut usize) -> Result<GroupsNow, CodecError> {
    match read_array::<1>(bytes, pos)? {
        [1] => {
            let one = |pos: &mut usize| Ok((read_string(bytes, pos, 1, MAX_NAME)?, read_u32(bytes, pos)?));
            Ok(GroupsNow::All(read_named(bytes, pos, MAX_GROUPS, one)?))
        }
        [2] => {
            let group = read_string(bytes, pos, 1, MAX_NAME)?;
            let people = read_named(bytes, pos, MAX_GROUP_PEOPLE, |pos| read_string(bytes, pos, 1, MAX_AUTHOR))?;
            Ok(GroupsNow::One { group, people })
        }
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// A group, as someone in a room sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// How many of its people are in the room.
    pub here: u32,
    /// Whether the person who asked is in it.
    pub mine: bool,
}

/// The groups frame answering `ListGroups` request `id`.
pub fn encode_groups(id: u32, groups: &[Group]) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(groups.len()).ok().filter(|_| groups.len() <= MAX_GROUPS).ok_or(CodecError::FieldLength)?;
    let mut out = vec![GROUPS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    for group in groups {
        write_str(&mut out, &group.name, 1, MAX_NAME)?;
        out.extend_from_slice(&group.here.to_be_bytes());
        out.push(u8::from(group.mine));
    }
    Ok(out)
}

/// Read exactly one groups frame: its request id and the groups.
pub fn decode_groups(bytes: &[u8]) -> Result<(u32, Vec<Group>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != GROUPS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_GROUPS {
        return Err(CodecError::FieldLength);
    }
    let mut groups = Vec::new();
    for _ in 0..count {
        let name = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        if !is_group_name(&name) {
            return Err(CodecError::FieldLength);
        }
        groups.push(Group { name, here: read_u32(bytes, &mut pos)?, mine: read_bool(bytes, &mut pos)? });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, groups))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn group(name: &str) -> Group {
        Group { name: name.to_owned(), here: 3, mine: true }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let request = Request::ListGroups { room: "general".into() };
        let bytes = encode_request(2, &request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), (2, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));

        let groups = vec![group("billing"), Group { mine: false, ..group("on-call") }];
        let bytes = encode_groups(4, &groups).unwrap();
        assert_eq!(decode_groups(&bytes).unwrap(), (4, groups));
        assert!((0..bytes.len()).all(|end| decode_groups(&bytes[..end]).is_err()));
        assert_eq!(decode_groups(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert!(encode_groups(4, &vec![group("a"); MAX_GROUPS + 1]).is_err());
        assert!(decode_groups(&encode_groups(4, &[group("No name")]).unwrap()).is_err(), "no mention can be that");
    }
}
