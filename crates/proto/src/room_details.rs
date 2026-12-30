//! A room's name and topic: changing them, and telling a person what they are for every room they are in (T319c,
//! REQUIREMENTS 2.2 "Group rooms"). Announced by `request::FEATURE_ROOM_DETAILS`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `DescribeRoom` (`request::DESCRIBE_ROOM`, tag 60): `str room | u8 what | str text`, where `what` is 1 for
//!   the name (`text` 1 to `new_room::MAX_ROOM_NAME` bytes) and 2 for the topic (`text` 0 to `MAX_ROOM_TOPIC` bytes;
//!   empty removes it). Answered `Ok { cursor }`: the cursor of the line the change wrote in the room, or the room's
//!   head when the text is what the room already has.
//! - details frame: `u8 tag (150) | u32 id | u16 n | n × (str room | str name | str topic)`, sent after every room-list
//!   frame with the same id, even when empty: one entry for each listed room, strictly ordered by room, `n` at most
//!   `request::MAX_ROOMS`. `topic` is empty for a room that has none.
//!
//! - with `more::ARCHIVING` (task T509), `what` 3 archives the room (`text` is `ARCHIVED`) or restores it (`text` empty),
//!   and an archived-rooms frame follows every details frame, with the same id: `u8 tag (171) | u32 id | u16 n | n × str
//!   room`, the listed rooms that somebody archived, strictly ordered. Imported archives are not among them.
//!   In the General room of a team it is the team, with every channel of it (task T538).
//!
//! - with `more::POSTING` (task T521), `what` 4 says who can write in the room; see `posting`, which has its frame.
//!
//! A room's short name, the one every other request uses, never changes.

use crate::message::{CodecError, MAX_NAME};
use crate::new_room::MAX_ROOM_NAME;
use crate::request::{MAX_ROOMS, read_array, read_string, read_u32, write_str};

/// The first byte of a details frame.
pub const DETAILS_TAG: u8 = 150;
/// The first byte of an archived-rooms frame.
pub const ARCHIVED_ROOMS_TAG: u8 = 171;
/// The text that archives a room; the empty text restores it.
pub const ARCHIVED: &str = "yes";
/// The most bytes a topic has on the wire.
pub const MAX_ROOM_TOPIC: usize = 800;

/// Whether `character` draws nothing or turns the text around it: zero-width spaces and word joiners, soft hyphens,
/// fillers, tags, and the marks, embeddings, overrides and isolates that set the direction of text. With one, a name
/// could read exactly like another, so the server takes no name or topic that has any, and a terminal is not sent
/// them. Not among them, because writing needs them: the zero-width joiner and non-joiner (U+200C, U+200D) and the
/// variation selectors, which shape letters and emoji. Look-alike letters of another alphabet are not found by this.
pub fn hidden(character: char) -> bool {
    matches!(
        character,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// Which of a room's details a `DescribeRoom` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Name,
    Topic,
    /// Whether it is archived: read-only for everyone until it is restored (task T509).
    Archived,
    /// Who can write in it (`posting::Posting`, task T521).
    Posting,
}

impl Detail {
    /// The byte that stands for it on the wire and in the journal.
    pub fn code(self) -> u8 {
        match self {
            Self::Name => 1,
            Self::Topic => 2,
            Self::Archived => 3,
            Self::Posting => 4,
        }
    }

    /// What a byte stands for.
    pub fn from_code(code: u8) -> Option<Self> {
        [Self::Name, Self::Topic, Self::Archived, Self::Posting].into_iter().find(|detail| detail.code() == code)
    }

    /// The fewest and the most bytes its text has on the wire.
    pub fn bounds(self) -> (usize, usize) {
        match self {
            Self::Name => (1, MAX_ROOM_NAME),
            Self::Topic => (0, MAX_ROOM_TOPIC),
            Self::Archived => (0, ARCHIVED.len()),
            Self::Posting => (0, crate::posting::Posting::Replies.text().len()),
        }
    }
}

/// A listed room's name and topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomDetail {
    pub room: String,
    pub name: String,
    /// Empty when the room has none.
    pub topic: String,
}

/// Encode the details frame that follows the room list answering request `id`. `FieldLength` for more than `MAX_ROOMS`
/// or a field outside its length, `BadKind(DETAILS_TAG)` for rooms not strictly ordered.
pub fn encode_details(id: u32, details: &[RoomDetail]) -> Result<Vec<u8>, CodecError> {
    if details.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    check_order(details)?;
    let mut out = vec![DETAILS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&u16::try_from(details.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for detail in details {
        write_str(&mut out, &detail.room, 1, MAX_NAME)?;
        write_str(&mut out, &detail.name, 1, MAX_ROOM_NAME)?;
        write_str(&mut out, &detail.topic, 0, MAX_ROOM_TOPIC)?;
    }
    Ok(out)
}

/// Decode exactly one details frame: its request id and the rooms. Errors in the order the bytes are read.
pub fn decode_details(bytes: &[u8]) -> Result<(u32, Vec<RoomDetail>), CodecError> {
    let mut pos = match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&DETAILS_TAG) => 1,
        Some(tag) => return Err(CodecError::BadKind(*tag)),
    };
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut details = Vec::with_capacity(count);
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let name = read_string(bytes, &mut pos, 1, MAX_ROOM_NAME)?;
        details.push(RoomDetail { room, name, topic: read_string(bytes, &mut pos, 0, MAX_ROOM_TOPIC)? });
    }
    check_order(&details)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, details))
}

/// Encode the archived-rooms frame that follows the details frame answering request `id`, with the same refusals.
pub fn encode_archived(id: u32, rooms: &[String]) -> Result<Vec<u8>, CodecError> {
    if rooms.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    check_archived(rooms)?;
    let mut out = vec![ARCHIVED_ROOMS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&u16::try_from(rooms.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for room in rooms {
        write_str(&mut out, room, 1, MAX_NAME)?;
    }
    Ok(out)
}

/// Decode exactly one archived-rooms frame: its request id and the rooms. Errors in the order the bytes are read.
pub fn decode_archived(bytes: &[u8]) -> Result<(u32, Vec<String>), CodecError> {
    let mut pos = match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&ARCHIVED_ROOMS_TAG) => 1,
        Some(tag) => return Err(CodecError::BadKind(*tag)),
    };
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let rooms = (0..count).map(|_| read_string(bytes, &mut pos, 1, MAX_NAME)).collect::<Result<Vec<_>, _>>()?;
    check_archived(&rooms)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, rooms))
}

fn check_archived(rooms: &[String]) -> Result<(), CodecError> {
    if rooms.is_sorted_by(|a, b| a < b) { Ok(()) } else { Err(CodecError::BadKind(ARCHIVED_ROOMS_TAG)) }
}

fn check_order(details: &[RoomDetail]) -> Result<(), CodecError> {
    if details.windows(2).all(|pair| pair[0].room < pair[1].room) { Ok(()) } else { Err(CodecError::BadKind(DETAILS_TAG)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::MAX_FRAME;
    use crate::request::{Request, decode_request, encode_request};

    fn detail(room: &str, name: &str, topic: &str) -> RoomDetail {
        RoomDetail { room: room.to_owned(), name: name.to_owned(), topic: topic.to_owned() }
    }

    #[test]
    fn the_archived_rooms_round_trip_and_partial_trailing_and_unordered_bytes_are_refused() -> Result<(), CodecError> {
        let rooms = ["plans".to_owned(), "site".to_owned()];
        let frame = encode_archived(7, &rooms)?;
        assert_eq!(decode_archived(&frame)?, (7, rooms.to_vec()));
        for cut in 0..frame.len() {
            assert!(decode_archived(&frame[..cut]).is_err(), "{cut} bytes");
        }
        assert_eq!(decode_archived(&[&frame[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert!(encode_archived(7, &["site".to_owned(), "plans".to_owned()]).is_err());
        assert!(encode_archived(7, &["site".to_owned(), "site".to_owned()]).is_err());
        let request = Request::DescribeRoom { room: "site".into(), what: Detail::Archived, text: ARCHIVED.into() };
        assert_eq!(decode_request(&encode_request(4, &request)?)?, (4, request));
        Ok(())
    }

    #[test]
    fn the_request_and_the_frame_round_trip_and_refuse_partial_trailing_and_unordered_bytes() -> Result<(), CodecError> {
        for (what, text) in [(Detail::Name, "Plans for May"), (Detail::Topic, "What we ship, and when"), (Detail::Topic, "")] {
            let request = Request::DescribeRoom { room: "plans".into(), what, text: text.to_owned() };
            let bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let rows = [detail("general", "General", ""), detail("plans", "Plans for May", "What we ship")];
        for rows in [&rows[..], &[]] {
            let bytes = encode_details(9, rows)?;
            assert_eq!(decode_details(&bytes)?, (9, rows.to_vec()));
            assert!((0..bytes.len()).all(|end| decode_details(&bytes[..end]).is_err()));
            assert_eq!(decode_details(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        assert!(encode_details(9, &[detail("b", "B", ""), detail("a", "A", "")]).is_err());
        let twice = [detail("a", "A", ""), detail("a", "A", "")];
        assert!(encode_details(9, &twice).is_err());
        Ok(())
    }

    #[test]
    fn what_hides_in_a_line_is_told_from_what_writing_needs() {
        for character in "\u{ad}\u{200b}\u{200e}\u{200f}\u{202a}\u{202e}\u{2060}\u{2066}\u{2069}\u{feff}\u{3164}\u{e0041}".chars() {
            assert!(hidden(character), "{:x}", u32::from(character));
        }
        // Letters, spaces, emoji and what joins and shapes them.
        for character in "a é\u{a0}\u{633}\u{200c}\u{200d}\u{fe0f}\u{1f468}\u{2764}".chars() {
            assert!(!hidden(character), "{:x}", u32::from(character));
        }
    }

    #[test]
    fn a_name_is_never_empty_a_topic_may_be_and_each_has_its_own_longest_text() -> Result<(), CodecError> {
        let describe = |what, text: String| encode_request(9, &Request::DescribeRoom { room: "plans".into(), what, text });
        assert!(describe(Detail::Name, String::new()).is_err());
        assert!(describe(Detail::Topic, String::new()).is_ok());
        for what in [Detail::Name, Detail::Topic] {
            let (_, most) = what.bounds();
            let bytes = describe(what, "a".repeat(most))?;
            assert!(decode_request(&bytes).is_ok());
            assert!(describe(what, "a".repeat(most + 1)).is_err());
        }
        // A name as long as a topic may be is refused when it is read, too: the limit goes by what is being changed.
        let mut long_name = describe(Detail::Topic, "a".repeat(MAX_ROOM_NAME + 1))?;
        let what = long_name.len() - (MAX_ROOM_NAME + 1) - 3;
        long_name[what] = Detail::Name.code();
        assert_eq!(decode_request(&long_name), Err(CodecError::FieldLength));
        let mut unknown = describe(Detail::Topic, "x".into())?;
        let what = unknown.len() - 4;
        unknown[what] = 5;
        assert_eq!(decode_request(&unknown), Err(CodecError::BadKind(5)));
        assert!(encode_details(9, &[detail("a", "", "")]).is_err());
        Ok(())
    }

    #[test]
    fn as_many_rooms_as_a_list_holds_fit_one_frame_with_the_longest_details() -> Result<(), CodecError> {
        let many: Vec<RoomDetail> =
            (0..=MAX_ROOMS).map(|n| detail(&format!("{n:064}"), &"n".repeat(MAX_ROOM_NAME), &"t".repeat(MAX_ROOM_TOPIC))).collect();
        let full = encode_details(9, &many[1..])?;
        assert!(full.len() <= MAX_FRAME);
        assert_eq!(decode_details(&full)?.1.len(), MAX_ROOMS);
        assert!(encode_details(9, &many).is_err());
        let mut lying = encode_details(9, &[])?;
        lying.truncate(lying.len() - 2);
        lying.extend_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(decode_details(&lying), Err(CodecError::FieldLength));
        Ok(())
    }
}
