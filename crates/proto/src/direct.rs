//! Direct messages: opening the room of two people, and saying which listed rooms are such rooms (T318, REQUIREMENTS
//! 2.1 "Direct messages"). Announced by `request::FEATURE_DIRECT`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `OpenDirect` (`request::OPEN_DIRECT`, tag 57): `str person` (0 to `request::MAX_AUTHOR` bytes), the other
//!   person's address; empty, or the asking person's own, for their private notes. Answered `Ok { cursor: 0 }` and then
//!   one room frame (`new_room::encode_room`, 147). The answer does not say whether the room is new.
//! - directs frame: `u8 tag (148) | u32 id | u16 n | n × (str room | str person)`, sent after every room-list frame
//!   with the same id, even when empty: the listed rooms that are direct messages, strictly ordered by room, `n` at most
//!   `request::MAX_ROOMS`. `person` is the other person's address, and empty for the reader's own notes.

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_ROOMS, read_array, read_string, read_u32, write_str};

/// The first byte of a directs frame.
pub const DIRECTS_TAG: u8 = 148;

/// A listed room that is a direct message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Direct {
    pub room: String,
    /// The other person's address; empty for the reader's own notes.
    pub person: String,
}

/// Encode the directs frame that follows the room list answering request `id`. `FieldLength` for more than `MAX_ROOMS`
/// or a field outside its length, `BadKind(DIRECTS_TAG)` for rooms not strictly ordered.
pub fn encode_directs(id: u32, directs: &[Direct]) -> Result<Vec<u8>, CodecError> {
    if directs.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    check_order(directs)?;
    let mut out = vec![DIRECTS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&u16::try_from(directs.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    for direct in directs {
        write_str(&mut out, &direct.room, 1, MAX_NAME)?;
        write_str(&mut out, &direct.person, 0, MAX_AUTHOR)?;
    }
    Ok(out)
}

/// Decode exactly one directs frame: its request id and the rooms. Errors in the order the bytes are read.
pub fn decode_directs(bytes: &[u8]) -> Result<(u32, Vec<Direct>), CodecError> {
    let mut pos = match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&DIRECTS_TAG) => 1,
        Some(tag) => return Err(CodecError::BadKind(*tag)),
    };
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut directs = Vec::with_capacity(count);
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        directs.push(Direct { room, person: read_string(bytes, &mut pos, 0, MAX_AUTHOR)? });
    }
    check_order(&directs)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, directs))
}

fn check_order(directs: &[Direct]) -> Result<(), CodecError> {
    if directs.windows(2).all(|pair| pair[0].room < pair[1].room) { Ok(()) } else { Err(CodecError::BadKind(DIRECTS_TAG)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn direct(room: &str, person: &str) -> Direct {
        Direct { room: room.to_owned(), person: person.to_owned() }
    }

    #[test]
    fn the_request_and_the_frame_round_trip_and_refuse_partial_trailing_and_unordered_bytes() -> Result<(), CodecError> {
        for person in ["", "bo@example.org"] {
            let request = Request::OpenDirect { person: person.to_owned() };
            let bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let rows = [direct("ana.bo.1", "bo@example.org"), direct("notes.2", "")];
        for rows in [&rows[..], &[]] {
            let bytes = encode_directs(9, rows)?;
            assert_eq!(decode_directs(&bytes)?, (9, rows.to_vec()));
            assert!((0..bytes.len()).all(|end| decode_directs(&bytes[..end]).is_err()));
            assert_eq!(decode_directs(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let mut swapped = encode_directs(9, &[direct("a", ""), direct("b", "")])?;
        assert!(encode_directs(9, &[direct("b", ""), direct("a", "")]).is_err());
        // The second room's name becomes the first one's: the same room twice.
        let second = swapped.len() - 3;
        swapped[second] = b'a';
        assert!(decode_directs(&swapped).is_err());
        Ok(())
    }

    #[test]
    fn a_count_above_the_limit_is_refused_whatever_follows_it() -> Result<(), CodecError> {
        let many: Vec<Direct> = (0..=MAX_ROOMS).map(|n| direct(&format!("r{n:04}"), "")).collect();
        assert_eq!(decode_directs(&encode_directs(9, &many[1..])?)?.1.len(), MAX_ROOMS);
        assert!(encode_directs(9, &many).is_err());
        let mut lying = encode_directs(9, &[])?;
        lying.truncate(lying.len() - 2);
        lying.extend_from_slice(&u16::MAX.to_be_bytes());
        assert_eq!(decode_directs(&lying), Err(CodecError::FieldLength));
        Ok(())
    }
}
