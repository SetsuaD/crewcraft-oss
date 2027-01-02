//! A moderator's way into rooms they are not in (task T495): a list of the server's rooms, and what is written in one.
//!
//! Owns: what a moderator asks for and the frame with the answer. Announced by `more::LOOK_INTO`. A service that its
//! server's operator lets look (task T554) asks the same without that, and is shown no direct message. Used by the server's
//! connection, which writes each answer to the audit log before it is sent, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `LookInto` (`request::LOOK_INTO`, tag 94), `u8 what` and then
//!   - 0, the rooms: `str words (0 to MAX_QUERY) | u8 after | [u64 last_ms | str room]`: those whose name or one of whose
//!     people has `words`. `after` 1 asks for the rooms after the one that follows, the last of the page before;
//!   - 1, one room: `str room | u64 before`: its newest messages, those before the cursor `before` unless that is 0.
//! - answered `Ok { cursor: n }` and then one frame: `u8 tag (169) | u32 id | u8 more | u8 what | u8 n` and then
//!   - 0: n × (`str room | u64 last_ms | str name | u8 archive | u32 members | u8 k | k × str person`), in the order of
//!     `RoomPlace`. Only a direct message, which has no name, comes with its `k` people;
//!   - 1: n × (`u64 cursor | u64 sent_ms | str author | str text`), the newest first.
//!
//! `more` 1 says there are more. A time of 0 is one that is not known, and for `last_ms` also a room without messages.

use std::cmp::Reverse;

use crate::message::{CodecError, MAX_NAME};
use crate::new_room::MAX_ROOM_NAME;
use crate::push::MAX_HTML;
use crate::request::{MAX_AUTHOR, MAX_QUERY, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame.
pub const LOOK_TAG: u8 = 169;
/// The most rooms or messages one frame holds.
pub const MAX_LOOK: usize = 50;
/// The most bytes of text the messages of one frame have together, unless one message alone has more.
pub const MAX_LOOK_TEXT: usize = 128 * 1024;
/// The people of a direct message.
const MAX_PAIR: usize = 2;

/// Where a room stands in the list: the one with the newest message first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPlace {
    pub last_ms: u64,
    pub room: String,
}

impl RoomPlace {
    pub fn order(&self) -> (Reverse<u64>, &str) {
        (Reverse(self.last_ms), &self.room)
    }
}

/// What a moderator asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The rooms that have `words`, after the room of the page before.
    Rooms { words: String, after: Option<RoomPlace> },
    /// The messages of `room` before the cursor `before`; the newest with 0.
    Messages { room: String, before: u64 },
}

/// A room of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SomeRoom {
    pub place: RoomPlace,
    /// Empty for a direct message.
    pub name: String,
    pub archive: bool,
    pub members: u32,
    /// The people of a direct message.
    pub people: Vec<String>,
}

/// A message as the moderator reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SomeMessage {
    pub cursor: u64,
    pub sent_ms: u64,
    pub author: String,
    /// Its words without formatting, then the names of its files.
    pub text: String,
}

/// One page of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Rooms(Vec<SomeRoom>),
    /// The newest first.
    Messages(Vec<SomeMessage>),
}

impl Page {
    pub fn len(&self) -> usize {
        match self {
            Self::Rooms(rooms) => rooms.len(),
            Self::Messages(messages) => messages.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Not too many, and in order.
    fn check(&self) -> Result<(), CodecError> {
        let in_order = match self {
            Self::Rooms(rooms) => rooms.iter().zip(rooms.iter().skip(1)).all(|(one, next)| one.place.order() < next.place.order()),
            Self::Messages(messages) => messages.iter().zip(messages.iter().skip(1)).all(|(one, next)| one.cursor > next.cursor),
        };
        if in_order && self.len() <= MAX_LOOK { Ok(()) } else { Err(CodecError::FieldLength) }
    }
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &Ask) -> Result<(), CodecError> {
    match ask {
        Ask::Rooms { words, after } => {
            out.push(0);
            write_str(out, words, 0, MAX_QUERY)?;
            out.push(u8::from(after.is_some()));
            if let Some(place) = after {
                out.extend_from_slice(&place.last_ms.to_be_bytes());
                write_str(out, &place.room, 1, MAX_NAME)?;
            }
        }
        Ask::Messages { room, before } => {
            out.push(1);
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&before.to_be_bytes());
        }
    }
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    match read_array(bytes, pos)? {
        [0] => {
            let words = read_string(bytes, pos, 0, MAX_QUERY)?;
            let after = if read_bool(bytes, pos)? {
                Some(RoomPlace { last_ms: read_u64(bytes, pos)?, room: read_string(bytes, pos, 1, MAX_NAME)? })
            } else {
                None
            };
            Ok(Ask::Rooms { words, after })
        }
        [1] => Ok(Ask::Messages { room: read_string(bytes, pos, 1, MAX_NAME)?, before: read_u64(bytes, pos)? }),
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// The frame answering `LookInto` request `id`. `FieldLength` for more than `MAX_LOOK`, and for a page out of order.
pub fn encode_page(id: u32, more: bool, page: &Page) -> Result<Vec<u8>, CodecError> {
    page.check()?;
    let mut out = vec![LOOK_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(more));
    out.push(u8::from(matches!(page, Page::Messages(_))));
    out.push(page.len() as u8);
    match page {
        Page::Rooms(rooms) => {
            for room in rooms {
                write_str(&mut out, &room.place.room, 1, MAX_NAME)?;
                out.extend_from_slice(&room.place.last_ms.to_be_bytes());
                write_str(&mut out, &room.name, 0, MAX_ROOM_NAME)?;
                out.push(u8::from(room.archive));
                out.extend_from_slice(&room.members.to_be_bytes());
                if room.people.len() > MAX_PAIR {
                    return Err(CodecError::FieldLength);
                }
                out.push(room.people.len() as u8);
                for person in &room.people {
                    write_str(&mut out, person, 1, MAX_AUTHOR)?;
                }
            }
        }
        Page::Messages(messages) => {
            for message in messages {
                out.extend_from_slice(&message.cursor.to_be_bytes());
                out.extend_from_slice(&message.sent_ms.to_be_bytes());
                write_str(&mut out, &message.author, 0, MAX_AUTHOR)?;
                write_str(&mut out, &message.text, 0, MAX_HTML)?;
            }
        }
    }
    Ok(out)
}

/// Read exactly one such frame: its request id, whether there are more, and the page.
pub fn decode_page(bytes: &[u8]) -> Result<(u32, bool, Page), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != LOOK_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, more) = (read_u32(bytes, &mut pos)?, read_bool(bytes, &mut pos)?);
    let messages = read_bool(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    let page = if messages {
        let mut messages = Vec::new();
        for _ in 0..count {
            messages.push(SomeMessage {
                cursor: read_u64(bytes, &mut pos)?,
                sent_ms: read_u64(bytes, &mut pos)?,
                author: read_string(bytes, &mut pos, 0, MAX_AUTHOR)?,
                text: read_string(bytes, &mut pos, 0, MAX_HTML)?,
            });
        }
        Page::Messages(messages)
    } else {
        let mut rooms = Vec::new();
        for _ in 0..count {
            let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
            let place = RoomPlace { last_ms: read_u64(bytes, &mut pos)?, room };
            let name = read_string(bytes, &mut pos, 0, MAX_ROOM_NAME)?;
            let (archive, members) = (read_bool(bytes, &mut pos)?, read_u32(bytes, &mut pos)?);
            let [people] = read_array::<1>(bytes, &mut pos)?;
            if usize::from(people) > MAX_PAIR {
                return Err(CodecError::FieldLength);
            }
            let people = (0..people).map(|_| read_string(bytes, &mut pos, 1, MAX_AUTHOR)).collect::<Result<_, _>>()?;
            rooms.push(SomeRoom { place, name, archive, members, people });
        }
        Page::Rooms(rooms)
    };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    page.check()?;
    Ok((id, more, page))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::frame::MAX_FRAME;
    use crate::request::{Request, decode_request, encode_request};

    fn room(last_ms: u64, slug: &str) -> SomeRoom {
        SomeRoom { place: RoomPlace { last_ms, room: slug.into() }, name: "Plans".into(), archive: true, members: 3, people: Vec::new() }
    }

    fn message(cursor: u64, text: &str) -> SomeMessage {
        SomeMessage { cursor, sent_ms: 9, author: "bo@example.org".into(), text: text.into() }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let asks = [
            Ask::Rooms { words: String::new(), after: None },
            Ask::Rooms { words: "plan".into(), after: Some(RoomPlace { last_ms: 5, room: "general".into() }) },
            Ask::Messages { room: "general".into(), before: 7 },
        ];
        for ask in asks {
            let request = Request::LookInto(ask);
            let bytes = encode_request(2, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (2, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let direct = SomeRoom { name: String::new(), people: vec!["ana@example.org".into(), "bo@example.org".into()], ..room(4, "d") };
        for page in [Page::Rooms(vec![room(9, "z"), direct, room(4, "e")]), Page::Messages(vec![message(8, "Two\nlines"), message(3, "")])] {
            let bytes = encode_page(4, true, &page).unwrap();
            assert_eq!(decode_page(&bytes).unwrap(), (4, true, page));
            assert!((0..bytes.len()).all(|end| decode_page(&bytes[..end]).is_err()));
            assert_eq!(decode_page(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        }
    }

    #[test]
    fn a_page_out_of_order_or_too_long_is_refused() {
        assert!(encode_page(1, false, &Page::Rooms(vec![room(1, "a"), room(2, "b")])).is_err());
        assert!(encode_page(1, false, &Page::Messages(vec![message(1, "a"), message(1, "b")])).is_err());
        let many: Vec<_> = (0..=MAX_LOOK as u64).rev().map(|cursor| message(cursor, "a")).collect();
        assert!(encode_page(1, false, &Page::Messages(many)).is_err());
        let three = SomeRoom { people: vec!["a".into(), "b".into(), "c".into()], ..room(1, "a") };
        assert!(encode_page(1, false, &Page::Rooms(vec![three])).is_err());
    }

    #[test]
    fn the_longest_page_fits_in_a_frame() {
        let long = "x".repeat(MAX_HTML);
        let mut messages: Vec<_> = (0..MAX_LOOK as u64).rev().map(|cursor| message(cursor, "")).collect();
        for message in messages.iter_mut().take(MAX_LOOK_TEXT.div_ceil(MAX_HTML)) {
            message.text.clone_from(&long);
        }
        assert!(encode_page(1, false, &Page::Messages(messages)).unwrap().len() < MAX_FRAME);
    }
}
