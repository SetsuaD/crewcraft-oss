//! Who has read how far in a room (task T485, REQUIREMENTS 2.3 "Read receipts").
//!
//! Owns: the answer and its frame. Announced by `more::RECEIPTS`. Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8): request `Receipts` (`request::RECEIPTS`, tag 82):
//! `str room (may be empty) | u8 set`. 0 only asks; 1 turns the asking person's receipts on, 2 off. Answered
//! `Ok { cursor: 0 }` and one frame: `u8 tag (162) | u32 id | u8 on (0 or 1) | u8 n | n × (str person | u64 cursor)`, the
//! others in the room, by name, and the cursor each has read up to.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const RECEIPTS_TAG: u8 = 162;
/// Rooms with more people than this have no receipts.
pub const MAX_PEOPLE: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Receipts {
    /// Whether the person shows others what they read, and sees what others did.
    pub on: bool,
    /// The others who do too, and the cursor each has read up to. Nobody in a room of more than `MAX_PEOPLE`.
    pub people: Vec<(String, u64)>,
}

pub fn encode_receipts(id: u32, receipts: &Receipts) -> Result<Vec<u8>, CodecError> {
    let count = u8::try_from(receipts.people.len()).ok().filter(|count| usize::from(*count) < MAX_PEOPLE).ok_or(CodecError::FieldLength)?;
    let mut out = vec![RECEIPTS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[u8::from(receipts.on), count]);
    for (person, cursor) in &receipts.people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
        out.extend_from_slice(&cursor.to_be_bytes());
    }
    Ok(out)
}

pub fn decode_receipts(bytes: &[u8]) -> Result<(u32, Receipts), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != RECEIPTS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let on = read_bool(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) >= MAX_PEOPLE {
        return Err(CodecError::FieldLength);
    }
    let person = |_| Ok((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_u64(bytes, &mut pos)?));
    let people = (0..count).map(person).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Receipts { on, people }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{MAX_PEOPLE, Receipts, decode_receipts, encode_receipts};
    use crate::message::CodecError;

    #[test]
    fn a_frame_comes_back_and_a_damaged_one_does_not() {
        let receipts = Receipts { on: true, people: vec![("ana@example.org".to_owned(), 7), ("bo@example.org".to_owned(), 0)] };
        let bytes = encode_receipts(9, &receipts).unwrap();
        assert_eq!(decode_receipts(&bytes), Ok((9, receipts)));
        (0..bytes.len()).for_each(|end| assert!(decode_receipts(&bytes[..end]).is_err(), "{end}"));
        assert_eq!(decode_receipts(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));

        let many = |count| Receipts { on: true, people: vec![("x".to_owned(), 1); count] };
        assert_eq!(encode_receipts(9, &many(MAX_PEOPLE)), Err(CodecError::FieldLength));
        let mut claimed = encode_receipts(9, &many(MAX_PEOPLE - 1)).unwrap();
        claimed[6] += 1;
        claimed.extend_from_slice(&[0, 1, b'x', 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(decode_receipts(&claimed), Err(CodecError::FieldLength));
    }
}
