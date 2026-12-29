//! A room for a record in another system, such as a ticket (task T494, REQUIREMENTS 2.2 "Linked rooms" and 2.11): a
//! service account names the record and is given its room, which the server makes the first time. Only a service
//! account's connection may ask for it.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `ServiceRoom` (`request::SERVICE_ROOM`, tag 93): `str record (1 to MAX_KEY) | str name (1 to
//!   MAX_ROOM_NAME) | u16 n | n × str address`, `n` at most `MAX_ROOM_PEOPLE`. Answered `Ok { cursor: 0 }` and then one
//!   linked room frame: `u8 tag (168) | u32 id | u8 found (0 or 1) | str room (1 to MAX_NAME) | u16 n | n × str address`:
//!   the room's short name, whether it was there already, and those named who are not in it.
//!
//! The record is the caller's own name for it, of the form `service_post::valid_key` asks for. It means nothing to the
//! server.

use crate::message::{CodecError, MAX_NAME};
use crate::new_room::{MAX_ROOM_PEOPLE, read_people, write_people};
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of a linked room frame.
pub const LINKED_TAG: u8 = 168;
/// The longest linked room frame.
pub const MAX_FRAME: usize = 10 + MAX_NAME + MAX_ROOM_PEOPLE * (2 + MAX_AUTHOR);

/// The room of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedRoom {
    /// Its short name, with which the service posts there.
    pub room: String,
    /// It was there already.
    pub found: bool,
    /// Those named who are not in the room: they have no account they can use, they left, or they were taken out.
    pub absent: Vec<String>,
}

/// Encode the frame answering `ServiceRoom` request `id`. `FieldLength` for a field outside its bounds.
pub fn encode_linked(id: u32, linked: &LinkedRoom) -> Result<Vec<u8>, CodecError> {
    if linked.absent.len() > MAX_ROOM_PEOPLE {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![LINKED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(linked.found));
    write_str(&mut out, &linked.room, 1, MAX_NAME)?;
    write_people(&mut out, &linked.absent)?;
    Ok(out)
}

/// Decode exactly one linked room frame: its request id and the room.
pub fn decode_linked(bytes: &[u8]) -> Result<(u32, LinkedRoom), CodecError> {
    match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&LINKED_TAG) => {}
        Some(other) => return Err(CodecError::BadKind(*other)),
    }
    let mut pos = 1;
    let id = read_u32(bytes, &mut pos)?;
    let found = match read_array(bytes, &mut pos)? {
        [0] => false,
        [1] => true,
        [other] => return Err(CodecError::BadKind(other)),
    };
    let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
    let absent = read_people(bytes, &mut pos, MAX_ROOM_PEOPLE)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, LinkedRoom { room, found, absent }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_request_and_its_frame_come_back_as_sent_and_nothing_partial_or_longer_does() -> Result<(), CodecError> {
        let people = |n: usize| (0..n).map(|n| format!("p{n:03}@example.org")).collect::<Vec<_>>();
        for named in [people(0), people(2), people(MAX_ROOM_PEOPLE)] {
            let request = Request::ServiceRoom { record: "ticket-118".into(), name: "Ticket 118".into(), people: named.clone() };
            let mut bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));

            let linked = LinkedRoom { room: "records.ticket-118.0011".into(), found: named.len() == 2, absent: named };
            let mut frame = encode_linked(7, &linked)?;
            assert!(frame.len() <= MAX_FRAME);
            assert_eq!(decode_linked(&frame)?, (7, linked));
            assert!((0..frame.len()).all(|end| decode_linked(&frame[..end]).is_err()));
            frame.push(0);
            assert_eq!(decode_linked(&frame), Err(CodecError::TrailingBytes));
        }
        let ask = |record: &str, name: &str, people| Request::ServiceRoom { record: record.into(), name: name.into(), people };
        for refused in [ask("", "Ticket", people(1)), ask("ticket", "", people(1)), ask("ticket", "Ticket", people(MAX_ROOM_PEOPLE + 1))] {
            assert_eq!(encode_request(1, &refused), Err(CodecError::FieldLength));
        }
        Ok(())
    }
}
