//! Making a group room and finding the people to put in it (T317, REQUIREMENTS 2.2 "Group rooms"). Announced by
//! `request::FEATURE_CREATE_ROOMS`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `FindPeople` (`request::FIND_PEOPLE`, tag 55): `str query` (0 to `request::MAX_QUERY` bytes), answered
//!   `Ok { cursor: n }` and then one people frame: `u8 tag (146) | u32 id | u8 more (0 or 1) | u16 n | n × str address`,
//!   the people with an account here whose address contains the query, ignoring case; the first ones for an empty query.
//!   Addresses are strictly ordered, `n` is at most `MAX_PEOPLE` and the person asking is not among them. `more` says
//!   that others match too.
//! - request `CreateRoom` (`request::CREATE_ROOM`, tag 56): `str name (1 to MAX_ROOM_NAME) | u16 n | n × str address`, `n`
//!   at most `MAX_ROOM_PEOPLE`, answered `Ok { cursor: 0 }` and then one room frame: `u8 tag (147) | u32 id | str room`,
//!   the new room, which the person asking owns.

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of a people frame.
pub const PEOPLE_TAG: u8 = 146;
/// The first byte of a room frame.
pub const ROOM_TAG: u8 = 147;
/// The most people one people frame carries.
pub const MAX_PEOPLE: usize = 50;
/// The most people one `CreateRoom` names.
pub const MAX_ROOM_PEOPLE: usize = 250;
/// The longest room name in a `CreateRoom`, in bytes: 64 characters of four bytes each.
pub const MAX_ROOM_NAME: usize = 256;

/// The people a `FindPeople` found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundPeople {
    /// Their addresses, strictly ordered.
    pub people: Vec<String>,
    /// Others match too.
    pub more: bool,
}

/// Encode the people frame answering `FindPeople` request `id`. `FieldLength` for more than `MAX_PEOPLE` people or an
/// address outside 1 to `MAX_AUTHOR` bytes, `BadKind(PEOPLE_TAG)` for addresses not strictly ordered.
pub fn encode_people(id: u32, found: &FoundPeople) -> Result<Vec<u8>, CodecError> {
    if found.people.len() > MAX_PEOPLE {
        return Err(CodecError::FieldLength);
    }
    check_order(&found.people)?;
    let mut out = vec![PEOPLE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(found.more));
    write_people(&mut out, &found.people)?;
    Ok(out)
}

/// Decode exactly one people frame: its request id and the people. Errors in the order the bytes are read.
pub fn decode_people(bytes: &[u8]) -> Result<(u32, FoundPeople), CodecError> {
    let mut pos = tag(bytes, PEOPLE_TAG)?;
    let id = read_u32(bytes, &mut pos)?;
    let more = match read_array(bytes, &mut pos)? {
        [0] => false,
        [1] => true,
        [other] => return Err(CodecError::BadKind(other)),
    };
    let people = read_people(bytes, &mut pos, MAX_PEOPLE)?;
    check_order(&people)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, FoundPeople { people, more }))
}

/// Encode the room frame answering `CreateRoom` request `id`. `FieldLength` for a room outside 1 to `MAX_NAME` bytes.
pub fn encode_room(id: u32, room: &str) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![ROOM_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_str(&mut out, room, 1, MAX_NAME)?;
    Ok(out)
}

/// Decode exactly one room frame: its request id and the room. Errors in the order the bytes are read.
pub fn decode_room(bytes: &[u8]) -> Result<(u32, String), CodecError> {
    let mut pos = tag(bytes, ROOM_TAG)?;
    let id = read_u32(bytes, &mut pos)?;
    let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, room))
}

/// `u16 n | n × str address`.
pub(crate) fn write_people(out: &mut Vec<u8>, people: &[String]) -> Result<(), CodecError> {
    out.extend_from_slice(&u16::try_from(people.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for person in people {
        write_str(out, person, 1, MAX_AUTHOR)?;
    }
    Ok(())
}

/// What `write_people` wrote, at most `max` of them.
pub(crate) fn read_people(bytes: &[u8], pos: &mut usize, max: usize) -> Result<Vec<String>, CodecError> {
    let count = usize::from(u16::from_be_bytes(read_array(bytes, pos)?));
    if count > max {
        return Err(CodecError::FieldLength);
    }
    let mut people = Vec::with_capacity(count);
    for _ in 0..count {
        people.push(read_string(bytes, pos, 1, MAX_AUTHOR)?);
    }
    Ok(people)
}

fn tag(bytes: &[u8], expected: u8) -> Result<usize, CodecError> {
    match bytes.first() {
        None => Err(CodecError::Truncated),
        Some(tag) if *tag == expected => Ok(1),
        Some(tag) => Err(CodecError::BadKind(*tag)),
    }
}

fn check_order(people: &[String]) -> Result<(), CodecError> {
    if people.windows(2).all(|pair| pair[0] < pair[1]) { Ok(()) } else { Err(CodecError::BadKind(PEOPLE_TAG)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_requests_and_frames_round_trip_and_refuse_partial_trailing_and_unordered_bytes() -> Result<(), CodecError> {
        let people = vec!["ana@example.org".to_owned(), "bo@example.org".to_owned()];
        for request in [
            Request::FindPeople { query: String::new() },
            Request::FindPeople { query: "ana".into() },
            Request::CreateRoom { name: "Site visits".into(), people: Vec::new() },
            Request::CreateRoom { name: "Site visits".into(), people: people.clone() },
        ] {
            let bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let found = FoundPeople { people: people.clone(), more: true };
        let listed = encode_people(9, &found)?;
        let made = encode_room(9, "site-visits")?;
        assert_eq!(decode_people(&listed)?, (9, found));
        assert_eq!(decode_room(&made)?, (9, "site-visits".to_owned()));
        for whole in [&listed, &made] {
            assert!((0..whole.len()).all(|end| decode_people(&whole[..end]).is_err() && decode_room(&whole[..end]).is_err()));
            let trailing = [whole.as_slice(), &[0]].concat();
            assert!(decode_people(&trailing).is_err() && decode_room(&trailing).is_err());
        }
        let backwards = FoundPeople { people: people.into_iter().rev().collect(), more: false };
        assert!(encode_people(9, &backwards).is_err());
        assert!(encode_request(9, &Request::CreateRoom { name: String::new(), people: Vec::new() }).is_err());
        assert!(encode_room(9, "").is_err());
        Ok(())
    }

    #[test]
    fn a_count_above_the_limit_is_refused_whatever_follows_it() -> Result<(), CodecError> {
        let many: Vec<String> = (0..=MAX_ROOM_PEOPLE).map(|n| format!("p{n:04}@example.org")).collect();
        let most = Request::CreateRoom { name: "All".into(), people: many[1..].to_vec() };
        assert_eq!(decode_request(&encode_request(9, &most)?)?.1, most);
        assert!(encode_request(9, &Request::CreateRoom { name: "All".into(), people: many.clone() }).is_err());
        assert!(encode_people(9, &FoundPeople { people: many, more: false }).is_err());
        let mut lying = encode_people(9, &FoundPeople::default())?;
        lying.truncate(lying.len() - 2);
        lying.extend_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(decode_people(&lying), Err(CodecError::FieldLength));
        Ok(())
    }
}
