//! Profile pictures (task T561, REQUIREMENTS 2.3 and 2.12): the small picture a person gives of themself.
//!
//! Owns: the fields of request `Picture`, the frame of its answers, and how large a picture is. Announced by `more::PICTURES`.
//! Used by the server's connection and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `mark` is a `u64` that is another one for another
//! picture; `bytes` is a `u32` length, then a JPEG or PNG file of at most `MAX_PICTURE` bytes):
//! - request `Picture` (`request::PICTURE`, tag 120): `u8 1 | u64 known` lists who has one, where `known` is the cursor of the
//!   last answer, 0 for none; `u8 2 | str person` reads the one of a person; `u8 3 | bytes` gives the person's own, without a
//!   byte: they have none from now on.
//! - A list is answered `Ok { cursor }` and, when that is not `known`, the frame `u8 tag (190) | u32 id | u8 1 | u16 n |
//!   n × (str person | u64 mark)`, by address. Reading is answered `Ok { cursor: 0 }` and the frame `u8 tag (190) | u32 id |
//!   u8 2 | bytes`, and giving `Ok { cursor: 0 }` alone.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame.
pub const PICTURE_TAG: u8 = 190;
/// The most bytes one picture has.
pub const MAX_PICTURE: usize = 64 * 1024;
/// The most pixels one has on a side.
pub const MAX_SIDE: u32 = 512;
/// The most people one list names.
pub const MAX_PICTURED: usize = 2048;

/// What a `Picture` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureAsk {
    List {
        known: u64,
    },
    Of {
        person: String,
    },
    /// Empty: the person has none any more.
    Give {
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PictureAnswer {
    /// Who has a picture, by address, each with its mark.
    List(Vec<(String, u64)>),
    Bytes(Vec<u8>),
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), CodecError> {
    if bytes.len() > MAX_PICTURE {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn read_bytes(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, CodecError> {
    let length = read_u32(bytes, pos)? as usize;
    if length > MAX_PICTURE {
        return Err(CodecError::FieldLength);
    }
    let read = bytes.get(*pos..*pos + length).ok_or(CodecError::Truncated)?;
    *pos += length;
    Ok(read.to_vec())
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &PictureAsk) -> Result<(), CodecError> {
    match ask {
        PictureAsk::List { known } => {
            out.push(1);
            out.extend_from_slice(&known.to_be_bytes());
            Ok(())
        }
        PictureAsk::Of { person } => {
            out.push(2);
            write_str(out, person, 1, MAX_AUTHOR)
        }
        PictureAsk::Give { bytes } => {
            out.push(3);
            write_bytes(out, bytes)
        }
    }
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<PictureAsk, CodecError> {
    match read_array(bytes, pos)? {
        [1] => Ok(PictureAsk::List { known: read_u64(bytes, pos)? }),
        [2] => Ok(PictureAsk::Of { person: read_string(bytes, pos, 1, MAX_AUTHOR)? }),
        [3] => Ok(PictureAsk::Give { bytes: read_bytes(bytes, pos)? }),
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// The frame answering `Picture` request `id`.
pub fn encode_picture(id: u32, answer: &PictureAnswer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![PICTURE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    match answer {
        PictureAnswer::List(people) => {
            if people.len() > MAX_PICTURED {
                return Err(CodecError::FieldLength);
            }
            out.push(1);
            out.extend_from_slice(&(people.len() as u16).to_be_bytes());
            for (person, mark) in people {
                write_str(&mut out, person, 1, MAX_AUTHOR)?;
                out.extend_from_slice(&mark.to_be_bytes());
            }
        }
        PictureAnswer::Bytes(bytes) => {
            out.push(2);
            write_bytes(&mut out, bytes)?;
        }
    }
    Ok(out)
}

/// Read the frame: the request it answers, and what it says.
pub fn decode_picture(bytes: &[u8]) -> Result<(u32, PictureAnswer), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != PICTURE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let answer = match read_array(bytes, &mut pos)? {
        [1] => {
            let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
            if count > MAX_PICTURED {
                return Err(CodecError::FieldLength);
            }
            let person = |_| Ok((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_u64(bytes, &mut pos)?));
            PictureAnswer::List((0..count).map(person).collect::<Result<_, CodecError>>()?)
        }
        [2] => PictureAnswer::Bytes(read_bytes(bytes, &mut pos)?),
        [other] => return Err(CodecError::BadKind(other)),
    };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, answer))
}

/// The cursor that answers a list of `people`: the same for the same, and never 0.
pub fn cursor(people: &[(String, u64)]) -> Result<u64, CodecError> {
    Ok(crate::presence::digest(&encode_picture(0, &PictureAnswer::List(people.to_vec()))?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn asks_and_answers_read_back_whole_and_never_cut_short() {
        for ask in [
            PictureAsk::List { known: 7 },
            PictureAsk::Of { person: "bo@example.org".into() },
            PictureAsk::Give { bytes: vec![1, 2, 3] },
            PictureAsk::Give { bytes: Vec::new() },
        ] {
            let request = Request::Picture(ask);
            let bytes = encode_request(5, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((5, request)));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err());
            }
        }
        let people = vec![("bo@example.org".to_owned(), 1), ("cy@example.org".to_owned(), u64::MAX)];
        for answer in [PictureAnswer::List(people.clone()), PictureAnswer::List(Vec::new()), PictureAnswer::Bytes(vec![9; 300])] {
            let frame = encode_picture(9, &answer).unwrap();
            assert_eq!(decode_picture(&frame), Ok((9, answer)));
            for end in 0..frame.len() {
                assert!(decode_picture(&frame[..end]).is_err());
            }
            assert!(decode_picture(&[frame, vec![0]].concat()).is_err());
        }
        assert_ne!(cursor(&people).unwrap(), cursor(&people[..1]).unwrap());
    }

    #[test]
    fn a_picture_over_the_limit_is_neither_written_nor_read() {
        let large = vec![0; MAX_PICTURE + 1];
        assert!(encode_request(1, &Request::Picture(PictureAsk::Give { bytes: large.clone() })).is_err());
        assert!(encode_picture(1, &PictureAnswer::Bytes(large.clone())).is_err());
        // A length nobody sends, with and without the bytes it promises.
        for (length, rest) in [(MAX_PICTURE as u32 + 1, &*large), (u32::MAX, &[])] {
            let frame = [&[PICTURE_TAG, 0, 0, 0, 1, 2][..], &length.to_be_bytes(), rest].concat();
            assert_eq!(decode_picture(&frame), Err(CodecError::FieldLength));
        }
    }
}
