//! Who is writing a message in a room right now (task T483, REQUIREMENTS 2.3 "Typing").
//!
//! Owns: the frame that answers. Announced by `more::WRITING`. Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8): request `Writing` (`request::WRITING`, tag 81):
//! `str room | u8 writing (0 or 1)`. 1: the asking person writes there; 0: they only ask. Answered `Ok { cursor: 0 }` and one
//! frame: `u8 tag (161) | u32 id | u8 n | n × str person`, the others who write there now, by name.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of the frame that answers.
pub const WRITING_TAG: u8 = 161;
/// The most people one frame names.
pub const MAX_WRITERS: usize = 16;

pub fn encode_writing(id: u32, people: &[String]) -> Result<Vec<u8>, CodecError> {
    let count = u8::try_from(people.len()).ok().filter(|count| usize::from(*count) <= MAX_WRITERS).ok_or(CodecError::FieldLength)?;
    let mut out = vec![WRITING_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(count);
    for person in people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
    }
    Ok(out)
}

pub fn decode_writing(bytes: &[u8]) -> Result<(u32, Vec<String>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != WRITING_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) > MAX_WRITERS {
        return Err(CodecError::FieldLength);
    }
    let people = (0..count).map(|_| read_string(bytes, &mut pos, 1, MAX_AUTHOR)).collect::<Result<_, _>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, people))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{MAX_WRITERS, decode_writing, encode_writing};
    use crate::message::CodecError;

    #[test]
    fn a_frame_comes_back_and_a_damaged_one_does_not() {
        let people = vec!["ana@example.org".to_owned(), "bo@example.org".to_owned()];
        let bytes = encode_writing(7, &people).unwrap();
        assert_eq!(decode_writing(&bytes), Ok((7, people)));
        (0..bytes.len()).for_each(|end| assert!(decode_writing(&bytes[..end]).is_err(), "{end}"));
        assert_eq!(decode_writing(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));

        let many = vec!["x".to_owned(); MAX_WRITERS + 1];
        assert_eq!(encode_writing(7, &many), Err(CodecError::FieldLength));
        let mut claimed = encode_writing(7, &many[1..]).unwrap();
        claimed[5] += 1;
        claimed.extend_from_slice(&[0, 1, b'x']);
        assert_eq!(decode_writing(&claimed), Err(CodecError::FieldLength));
    }
}
