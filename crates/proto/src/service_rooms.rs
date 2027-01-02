//! A service account's own rooms (T551): what a program needs to know to follow all of them (docs/REQUIREMENTS.md
//! 2.11). Only a service account's connection may ask.
//!
//! Owns: the rooms page and its bytes. Called by: the server's `connection` and `service_reads`, and a service's client.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ServiceRooms` (`request::SERVICE_ROOMS`, tag 110): `str after (0 to MAX_NAME)`: the rooms the service is
//!   in whose short name comes after `after`, by short name. Answered `Ok { cursor: 0 }` and then one rooms page:
//!   `u8 tag (183) | u32 id | u8 more | u16 n (at most MAX_ROOMS) | n × (str room (1 to MAX_NAME) | str name (1 to
//!   MAX_ROOM_NAME) | u8 direct | u64 head)`. `direct` (T552): it is the service's direct message with one person.
//!
//! `head` is the position of the room's last change when the service may read the room, and 0 when it may not: that
//! something happened there is not the service's to know. A room that may be read always has one, the line that says so.

use crate::message::{CodecError, MAX_NAME};
use crate::new_room::MAX_ROOM_NAME;
use crate::request::{read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a rooms page.
pub const ROOMS_PAGE_TAG: u8 = 183;
/// The most rooms in one page.
pub const MAX_ROOMS: usize = 500;
/// The longest rooms page.
pub const MAX_FRAME: usize = 8 + MAX_ROOMS * (2 + MAX_NAME + 2 + MAX_ROOM_NAME + 1 + 8);

/// One room a service is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnRoom {
    /// Its short name, with which the service posts there.
    pub room: String,
    /// The name people see.
    pub name: String,
    /// It is the service's direct message with one person: what they write there is written to the service.
    pub direct: bool,
    /// The position of its last change, when the service may read it.
    pub head: Option<u64>,
}

/// Some of a service's rooms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomsPage {
    pub rooms: Vec<OwnRoom>,
    /// There are more, after the last of these.
    pub more: bool,
}

/// Encode the frame answering `ServiceRooms` request `id`. `FieldLength` for a field outside its bounds.
pub fn encode_rooms_page(id: u32, page: &RoomsPage) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(page.rooms.len()).ok().filter(|_| page.rooms.len() <= MAX_ROOMS).ok_or(CodecError::FieldLength)?;
    let mut out = vec![ROOMS_PAGE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(page.more));
    out.extend_from_slice(&count.to_be_bytes());
    for room in &page.rooms {
        write_str(&mut out, &room.room, 1, MAX_NAME)?;
        write_str(&mut out, &room.name, 1, MAX_ROOM_NAME)?;
        out.push(u8::from(room.direct));
        out.extend_from_slice(&room.head.unwrap_or(0).to_be_bytes());
    }
    Ok(out)
}

/// Decode exactly one rooms page: its request id and the rooms.
pub fn decode_rooms_page(bytes: &[u8]) -> Result<(u32, RoomsPage), CodecError> {
    match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&ROOMS_PAGE_TAG) => {}
        Some(other) => return Err(CodecError::BadKind(*other)),
    }
    let mut pos = 1;
    let id = read_u32(bytes, &mut pos)?;
    let more = read_bool(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut rooms = Vec::new();
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let name = read_string(bytes, &mut pos, 1, MAX_ROOM_NAME)?;
        let direct = read_bool(bytes, &mut pos)?;
        rooms.push(OwnRoom { room, name, direct, head: Some(read_u64(bytes, &mut pos)?).filter(|head| *head != 0) });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, RoomsPage { rooms, more }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_request_and_its_page_come_back_as_sent_and_nothing_partial_or_longer_does() -> Result<(), CodecError> {
        for after in ["", "work-hours"] {
            let request = Request::ServiceRooms { after: after.into() };
            let mut bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));
        }
        let room = |n: usize| OwnRoom {
            room: format!("{n:0>MAX_NAME$}"),
            name: "N".repeat(MAX_ROOM_NAME),
            direct: n == 1,
            head: (n % 2 == 1).then_some(n as u64),
        };
        for (count, more) in [(0, false), (3, false), (MAX_ROOMS, true)] {
            let page = RoomsPage { rooms: (0..count).map(room).collect(), more };
            let mut frame = encode_rooms_page(7, &page)?;
            assert!(frame.len() <= MAX_FRAME);
            assert_eq!(decode_rooms_page(&frame)?, (7, page));
            assert!((0..frame.len().min(1000)).all(|end| decode_rooms_page(&frame[..end]).is_err()));
            frame.push(0);
            assert_eq!(decode_rooms_page(&frame), Err(CodecError::TrailingBytes));
        }
        let long = RoomsPage { rooms: (0..=MAX_ROOMS).map(room).collect(), more: false };
        assert_eq!(encode_rooms_page(1, &long), Err(CodecError::FieldLength));
        // The same room so many times, whoever sent it.
        let one = encode_rooms_page(1, &RoomsPage { rooms: vec![room(1)], more: false })?;
        let of = |count: usize| [&one[..6], &(count as u16).to_be_bytes(), &one[8..].repeat(count)].concat();
        assert_eq!(decode_rooms_page(&of(MAX_ROOMS)).map(|(_, page)| page.rooms.len()), Ok(MAX_ROOMS));
        assert_eq!(decode_rooms_page(&of(MAX_ROOMS + 1)), Err(CodecError::FieldLength));
        Ok(())
    }
}
