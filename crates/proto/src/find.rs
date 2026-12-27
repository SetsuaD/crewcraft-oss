//! Search over all of a person's messages, page after page (task T492).
//!
//! Owns: what a search asks for and the frame with what it found. Announced by `more::FIND`. Used by the server's
//! connection and by the client's session. `Search` (tag 9) stays for older clients: its one list ends at `MAX_HITS`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `Find` (`request::FIND`, tag 91): `str query (0 to MAX_QUERY) | u8 scope | str room (0 to MAX_NAME) | u8 after |
//!   [u64 sent_ms | str room | u64 cursor]`. `scope` 0 is every room, 1 the active rooms, 2 the archive; an empty `room`
//!   asks for all rooms of the scope. `after` 1 asks for what comes after the message that follows, the last one of the page
//!   before. Answered `Ok { cursor: n }` and then one found frame: `u8 tag (166) | u32 id | u8 more | u8 n | n × (str room |
//!   u64 cursor | u64 sent_ms | str author | str snippet)`, in the order of `Place`. `more` 1 says there are more.

use std::cmp::Reverse;

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_QUERY, MAX_SNIPPET, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a found frame.
pub const FOUND_TAG: u8 = 166;
/// The most messages one frame holds.
pub const MAX_FOUND: usize = 50;

/// The kind of rooms a search looks in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    /// Rooms that are not in the archive.
    Active,
    Archive,
}

/// Where a message stands in the results: the newest first, and those of one moment by room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// When it was sent; 0 when the server does not know.
    pub sent_ms: u64,
    pub room: String,
    pub cursor: u64,
}

impl Place {
    /// What the results are sorted by.
    pub fn order(&self) -> (Reverse<u64>, &str, Reverse<u64>) {
        (Reverse(self.sent_ms), &self.room, Reverse(self.cursor))
    }
}

/// What a search asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ask {
    pub query: String,
    pub scope: Scope,
    /// Only this room.
    pub room: Option<String>,
    /// What comes after this message; the first page otherwise.
    pub after: Option<Place>,
}

/// One message that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub place: Place,
    /// Empty when the server does not know it any more.
    pub author: String,
    /// The start of its text.
    pub snippet: String,
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &Ask) -> Result<(), CodecError> {
    write_str(out, &ask.query, 0, MAX_QUERY)?;
    out.push(ask.scope as u8);
    match &ask.room {
        Some(room) => write_str(out, room, 1, MAX_NAME)?,
        None => write_str(out, "", 0, 0)?,
    }
    out.push(u8::from(ask.after.is_some()));
    if let Some(place) = &ask.after {
        out.extend_from_slice(&place.sent_ms.to_be_bytes());
        write_str(out, &place.room, 1, MAX_NAME)?;
        out.extend_from_slice(&place.cursor.to_be_bytes());
    }
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    let query = read_string(bytes, pos, 0, MAX_QUERY)?;
    let scope = match read_array(bytes, pos)? {
        [0] => Scope::All,
        [1] => Scope::Active,
        [2] => Scope::Archive,
        [other] => return Err(CodecError::BadKind(other)),
    };
    let room = Some(read_string(bytes, pos, 0, MAX_NAME)?).filter(|room| !room.is_empty());
    let after = if read_bool(bytes, pos)? {
        Some(Place { sent_ms: read_u64(bytes, pos)?, room: read_string(bytes, pos, 1, MAX_NAME)?, cursor: read_u64(bytes, pos)? })
    } else {
        None
    };
    Ok(Ask { query, scope, room, after })
}

/// The found frame answering `Find` request `id`. `FieldLength` for more than `MAX_FOUND`, and for messages out of order.
pub fn encode_found(id: u32, more: bool, found: &[Found]) -> Result<Vec<u8>, CodecError> {
    check(found)?;
    let mut out = vec![FOUND_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(more));
    out.push(found.len() as u8);
    for message in found {
        write_str(&mut out, &message.place.room, 1, MAX_NAME)?;
        out.extend_from_slice(&message.place.cursor.to_be_bytes());
        out.extend_from_slice(&message.place.sent_ms.to_be_bytes());
        write_str(&mut out, &message.author, 0, MAX_AUTHOR)?;
        write_str(&mut out, &message.snippet, 0, MAX_SNIPPET)?;
    }
    Ok(out)
}

/// Read exactly one found frame: its request id, whether there are more messages, and the messages.
pub fn decode_found(bytes: &[u8]) -> Result<(u32, bool, Vec<Found>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != FOUND_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, more) = (read_u32(bytes, &mut pos)?, read_bool(bytes, &mut pos)?);
    let [count] = read_array::<1>(bytes, &mut pos)?;
    let mut found = Vec::new();
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let (cursor, sent_ms) = (read_u64(bytes, &mut pos)?, read_u64(bytes, &mut pos)?);
        found.push(Found {
            place: Place { sent_ms, room, cursor },
            author: read_string(bytes, &mut pos, 0, MAX_AUTHOR)?,
            snippet: read_string(bytes, &mut pos, 0, MAX_SNIPPET)?,
        });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check(&found)?;
    Ok((id, more, found))
}

fn check(found: &[Found]) -> Result<(), CodecError> {
    let in_order = found.iter().zip(found.iter().skip(1)).all(|(one, next)| one.place.order() < next.place.order());
    if in_order && found.len() <= MAX_FOUND { Ok(()) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn place(sent_ms: u64, room: &str, cursor: u64) -> Place {
        Place { sent_ms, room: room.into(), cursor }
    }

    fn message(sent_ms: u64, room: &str, cursor: u64) -> Found {
        Found { place: place(sent_ms, room, cursor), author: "bo".into(), snippet: "The plan".into() }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let asks = [
            Ask::default(),
            Ask { query: "plan".into(), scope: Scope::Active, room: Some("general".into()), after: None },
            Ask { query: "plan".into(), scope: Scope::Archive, room: None, after: Some(place(5, "general", 9)) },
        ];
        for ask in asks {
            let request = Request::Find(ask);
            let bytes = encode_request(2, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (2, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let found = vec![message(9, "b", 1), message(8, "a", 7), message(8, "a", 6), message(8, "b", 9)];
        let bytes = encode_found(4, true, &found).unwrap();
        assert_eq!(decode_found(&bytes).unwrap(), (4, true, found));
        assert!((0..bytes.len()).all(|end| decode_found(&bytes[..end]).is_err()));
        assert_eq!(decode_found(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
    }

    #[test]
    fn messages_out_of_order_and_too_many_are_refused() {
        for wrong in [[message(1, "a", 1), message(2, "a", 2)], [message(1, "a", 1), message(1, "a", 1)]] {
            assert!(encode_found(1, false, &wrong).is_err());
        }
        let many: Vec<Found> = (0..=MAX_FOUND as u64).rev().map(|n| message(n, "a", n)).collect();
        assert!(encode_found(1, false, &many).is_err());
        assert!(encode_found(1, false, &many[1..]).is_ok());
    }
}
