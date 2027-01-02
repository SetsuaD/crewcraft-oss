//! Who is in a room: listing its people, and adding, removing and changing them (T319a, REQUIREMENTS 2.2 "Group
//! rooms"). Announced by `request::FEATURE_MEMBERS`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ListMembers` (`request::LIST_MEMBERS`, tag 58): `str room`, answered `Ok { cursor: n }` and then one
//!   members frame: `u8 tag (149) | u32 id | u8 mine | u8 changes | u8 more (0 or 1) | u16 n | n × (str address | u8
//!   role)`. `mine` is the asking person's role, and they are always among the `n`. `changes` says what this room
//!   allows at all, whatever the asker's role: 0 every change, 1 only leaving and removing, 2 none. Addresses are
//!   strictly ordered, `n` is at most `MAX_LISTED_MEMBERS`, and `more` says the room has others too. A role is 0 guest,
//!   1 member, 2 admin, 3 owner.
//! - request `ChangeMember` (`request::CHANGE_MEMBER`, tag 59): `str room | str person (1 to request::MAX_AUTHOR) | u8
//!   change | u8 seen`, where a change is 1 add as a member, 2 remove (one's own address: leave), 3 make a member, 4
//!   make an admin, 5 make an owner, 6 allow to post where only admins may and 7 no longer (both only with
//!   `more::POSTERS`, task T540), and `seen` is the role the asker last saw the person have. A role change is
//!   refused when the person has another role by now, so nobody demotes someone by acting on an old list; for adding,
//!   removing, 6 and 7 `seen` says nothing. Answered `Ok { cursor }`: the cursor of the line the change wrote in the room, or
//!   the room's head when there was nothing to change.
//! - push `RoomLine` (`push::ROOM_LINE`, tag 88): the line the server wrote for a change. See `push`.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of a members frame.
pub const MEMBERS_TAG: u8 = 149;
/// The most people one members frame carries.
pub const MAX_LISTED_MEMBERS: usize = 512;

/// What a person may do in a room, in increasing power.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberRole {
    Guest,
    Member,
    Admin,
    Owner,
}

impl MemberRole {
    /// The byte that stands for the role on the wire.
    pub fn code(self) -> u8 {
        match self {
            Self::Guest => 0,
            Self::Member => 1,
            Self::Admin => 2,
            Self::Owner => 3,
        }
    }

    /// The role a wire byte stands for.
    pub fn from_code(code: u8) -> Option<Self> {
        [Self::Guest, Self::Member, Self::Admin, Self::Owner].into_iter().find(|role| role.code() == code)
    }
}

/// One change to who is in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberChange {
    /// Put the person in the room, as a member.
    Add,
    /// Take the person out; with one's own address, leave.
    Remove,
    MakeMember,
    MakeAdmin,
    MakeOwner,
    /// Let a member post in a room where only admins may (task T540).
    AllowPosts,
    /// No longer let them.
    StopPosts,
}

impl MemberChange {
    /// The byte that stands for the change on the wire and in the journal.
    pub fn code(self) -> u8 {
        match self {
            Self::Add => 1,
            Self::Remove => 2,
            Self::MakeMember => 3,
            Self::MakeAdmin => 4,
            Self::MakeOwner => 5,
            Self::AllowPosts => 6,
            Self::StopPosts => 7,
        }
    }

    /// The change a byte stands for.
    pub fn from_code(code: u8) -> Option<Self> {
        [Self::Add, Self::Remove, Self::MakeMember, Self::MakeAdmin, Self::MakeOwner, Self::AllowPosts, Self::StopPosts]
            .into_iter()
            .find(|change| change.code() == code)
    }
}

/// What a room allows to be changed about who is in it, whatever the asking person's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changes {
    /// Adding, removing, leaving and roles.
    Any,
    /// Only leaving and removing: nobody new, and no other roles.
    RemovalOnly,
    /// Nothing: a direct message, someone's notes or an archive.
    Fixed,
}

impl Changes {
    /// The byte that stands for it on the wire.
    pub fn code(self) -> u8 {
        match self {
            Self::Any => 0,
            Self::RemovalOnly => 1,
            Self::Fixed => 2,
        }
    }

    /// What a wire byte stands for.
    pub fn from_code(code: u8) -> Option<Self> {
        [Self::Any, Self::RemovalOnly, Self::Fixed].into_iter().find(|changes| changes.code() == code)
    }
}

/// The people in a room, as one of them is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    /// The asking person's own role.
    pub mine: MemberRole,
    /// What this room allows to be changed.
    pub changes: Changes,
    /// The room has more people than `people` holds.
    pub more: bool,
    /// Addresses, strictly ordered, each with its role.
    pub people: Vec<(String, MemberRole)>,
}

/// Encode the members frame answering `ListMembers` request `id`. `FieldLength` for more than `MAX_LISTED_MEMBERS`
/// people or an address outside 1 to `MAX_AUTHOR` bytes, `BadKind(MEMBERS_TAG)` for addresses not strictly ordered.
pub fn encode_members(id: u32, members: &Members) -> Result<Vec<u8>, CodecError> {
    if members.people.len() > MAX_LISTED_MEMBERS {
        return Err(CodecError::FieldLength);
    }
    check_order(&members.people)?;
    let mut out = vec![MEMBERS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[members.mine.code(), members.changes.code(), u8::from(members.more)]);
    out.extend_from_slice(&u16::try_from(members.people.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for (person, role) in &members.people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
        out.push(role.code());
    }
    Ok(out)
}

/// Decode exactly one members frame: its request id and the people. Errors in the order the bytes are read.
pub fn decode_members(bytes: &[u8]) -> Result<(u32, Members), CodecError> {
    let mut pos = match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&MEMBERS_TAG) => 1,
        Some(tag) => return Err(CodecError::BadKind(*tag)),
    };
    let id = read_u32(bytes, &mut pos)?;
    let [mine, changes, more] = read_array(bytes, &mut pos)?;
    let mine = role(mine)?;
    let changes = Changes::from_code(changes).ok_or(CodecError::BadKind(changes))?;
    let more = match more {
        0 => false,
        1 => true,
        other => return Err(CodecError::BadKind(other)),
    };
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_LISTED_MEMBERS {
        return Err(CodecError::FieldLength);
    }
    let mut people = Vec::with_capacity(count);
    for _ in 0..count {
        let person = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
        let [code] = read_array(bytes, &mut pos)?;
        people.push((person, role(code)?));
    }
    check_order(&people)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Members { mine, changes, more, people }))
}

fn role(code: u8) -> Result<MemberRole, CodecError> {
    MemberRole::from_code(code).ok_or(CodecError::BadKind(code))
}

fn check_order(people: &[(String, MemberRole)]) -> Result<(), CodecError> {
    if people.windows(2).all(|pair| pair[0].0 < pair[1].0) { Ok(()) } else { Err(CodecError::BadKind(MEMBERS_TAG)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::{Push, decode_push, encode_push};
    use crate::request::{Request, decode_request, encode_request};

    fn members() -> Members {
        Members {
            mine: MemberRole::Admin,
            changes: Changes::RemovalOnly,
            more: true,
            people: vec![("ana@example.org".to_owned(), MemberRole::Owner), ("bo@example.org".to_owned(), MemberRole::Admin)],
        }
    }

    #[test]
    fn the_requests_the_frame_and_the_line_round_trip_and_refuse_partial_and_trailing_bytes() -> Result<(), CodecError> {
        let mut requests = vec![Request::ListMembers { room: "general".into() }];
        for change in [MemberChange::Add, MemberChange::Remove, MemberChange::MakeMember, MemberChange::MakeAdmin, MemberChange::MakeOwner] {
            requests.push(Request::ChangeMember { room: "general".into(), person: "a".repeat(MAX_AUTHOR), change, seen: MemberRole::Admin });
        }
        for request in requests {
            let bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let frame = encode_members(9, &members())?;
        assert_eq!(decode_members(&frame)?, (9, members()));
        assert!((0..frame.len()).all(|end| decode_members(&frame[..end]).is_err()));
        assert_eq!(decode_members(&[frame.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        let line = Push::RoomLine { room: "general".into(), cursor: 7, text: format!("{} left.", "a".repeat(MAX_AUTHOR)) };
        let bytes = encode_push(&line)?;
        assert_eq!(decode_push(&bytes)?, line);
        assert!((0..bytes.len()).all(|end| decode_push(&bytes[..end]).is_err()));
        assert_eq!(decode_push(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn a_change_or_a_frame_that_says_something_unknown_is_refused() -> Result<(), CodecError> {
        let change = Request::ChangeMember {
            room: "general".into(),
            person: "bo@example.org".into(),
            change: MemberChange::MakeOwner,
            seen: MemberRole::Member,
        };
        let bytes = encode_request(9, &change)?;
        // The last two bytes: the change, then the role seen.
        for (back, unknowns) in [(2, [0, 8, 255]), (1, [4, 9, 255])] {
            for unknown in unknowns {
                let mut changed = bytes.clone();
                let at = changed.len() - back;
                changed[at] = unknown;
                assert_eq!(decode_request(&changed), Err(CodecError::BadKind(unknown)));
            }
        }
        let nobody = Request::ChangeMember { room: "general".into(), person: String::new(), change: MemberChange::Add, seen: MemberRole::Member };
        assert_eq!(encode_request(9, &nobody), Err(CodecError::FieldLength));

        let frame = encode_members(9, &members())?;
        // After the tag and the id: the asker's role, what may change, and whether there are more.
        for (at, unknown) in [(5, 4), (6, 3), (7, 2)] {
            let mut changed = frame.clone();
            changed[at] = unknown;
            assert_eq!(decode_members(&changed), Err(CodecError::BadKind(unknown)));
        }
        let mut changed = frame.clone();
        *changed.last_mut().ok_or(CodecError::Truncated)? = 4;
        assert_eq!(decode_members(&changed), Err(CodecError::BadKind(4)));

        let mut unordered = members();
        unordered.people.reverse();
        assert_eq!(encode_members(9, &unordered), Err(CodecError::BadKind(MEMBERS_TAG)));
        let mut repeated = members();
        repeated.people[1] = repeated.people[0].clone();
        assert_eq!(encode_members(9, &repeated), Err(CodecError::BadKind(MEMBERS_TAG)));
        let mut many = members();
        many.people = (0..=MAX_LISTED_MEMBERS).map(|n| (format!("p{n:04}@example.org"), MemberRole::Member)).collect();
        assert_eq!(encode_members(9, &many), Err(CodecError::FieldLength));
        Ok(())
    }
}
