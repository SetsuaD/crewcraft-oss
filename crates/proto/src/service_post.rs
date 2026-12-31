//! Posting as a service account (T620f): another program's message in a room, made exactly once however often the
//! program retries. Only a service account's connection may ask for it (docs/REQUIREMENTS.md 2.11).
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `ServicePost` (`request::SERVICE_POST`, tag 64): `str room (1 to MAX_NAME) | str key (1 to MAX_KEY) |
//!   str text (0 to MAX_BODY)`. Answered `Ok { cursor }`, the message's cursor, and then one posted frame:
//!   `u8 tag (153) | u32 id | u8 found`, where `found` is 0 when this request made the message and 1 when an earlier
//!   request with the same key and the same text had made it.
//!
//! - request `ServiceNotify` (`request::SERVICE_NOTIFY`, tag 65, task T621): `str person (1 to MAX_AUTHOR) | str room
//!   name (1 to MAX_NAME) | str key (1 to MAX_KEY) | str text (0 to MAX_BODY)`: the same, in the person's own room of
//!   that name, which the server makes if there is none. Answered as `ServicePost` is.
//!
//! - request `ServiceDirect` (`request::SERVICE_DIRECT`, tag 111, task T552): `str person (1 to MAX_AUTHOR) | str key (1 to
//!   MAX_KEY) | str text (0 to MAX_BODY)`: the same, in the direct message of the service and the person. Answered as
//!   `ServicePost` is.
//!
//! - request `ServicePostFiles` (`request::SERVICE_POST_FILES`, tag 132, task T635): what `ServicePost` has, then `u8 count
//!   (1 to MAX_POST_FILES) | count x (str name (1 to MAX_FILE_NAME) | 32 SHA-256)`: the same, with files, in this order. Each
//!   is one the service uploaded to the room (`UploadBegin` and what follows it) that is in no message yet, found by its
//!   name and what is in it. Answered as `ServicePost` is, or `E_NO_SUCH_FILE` when a file is not there: the service
//!   asks, uploads them if it is told so, and asks again. So one that asks again after a lost answer uploads nothing.
//!
//! The key is the caller's own name for the message: `valid_key`. A key that was used with another text, or other files, is refused
//! (the server's `E_CONFLICT`), so a retry is safe and a key can never stand for two messages.

use crate::message::CodecError;
use crate::request::{MAX_FILE_NAME, MAX_POST_FILES, read_array, read_string, write_str};

/// The longest key, in bytes.
pub const MAX_KEY: usize = 64;
/// The first byte of a posted frame.
pub const POSTED_TAG: u8 = 153;

/// A file of a service's message: its name, and the SHA-256 of what is in it (task T635).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOf {
    pub name: String,
    pub sha256: [u8; 32],
}

pub(crate) fn write_files(out: &mut Vec<u8>, files: &[FileOf]) -> Result<(), CodecError> {
    let count = u8::try_from(files.len()).ok().filter(|count| (1..=MAX_POST_FILES).contains(&usize::from(*count))).ok_or(CodecError::FieldLength)?;
    out.push(count);
    for file in files {
        write_str(out, &file.name, 1, MAX_FILE_NAME)?;
        out.extend_from_slice(&file.sha256);
    }
    Ok(())
}

pub(crate) fn read_files(bytes: &[u8], pos: &mut usize) -> Result<Vec<FileOf>, CodecError> {
    let [count] = read_array::<1>(bytes, pos)?;
    if !(1..=MAX_POST_FILES).contains(&usize::from(count)) {
        return Err(CodecError::FieldLength);
    }
    (0..count).map(|_| Ok(FileOf { name: read_string(bytes, pos, 1, MAX_FILE_NAME)?, sha256: read_array::<32>(bytes, pos)? })).collect()
}

/// Whether `key` may name a service's message: 1 to `MAX_KEY` printable ASCII characters, none of them a space.
pub fn valid_key(key: &str) -> bool {
    (1..=MAX_KEY).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Encode the posted frame answering `ServicePost` request `id`.
pub fn encode_posted(id: u32, found: bool) -> Vec<u8> {
    let mut out = vec![POSTED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(found));
    out
}

/// Decode exactly one posted frame: its request id and whether the message was there already.
pub fn decode_posted(bytes: &[u8]) -> Result<(u32, bool), CodecError> {
    match bytes {
        [] => Err(CodecError::Truncated),
        [tag, ..] if *tag != POSTED_TAG => Err(CodecError::BadKind(*tag)),
        [_, a, b, c, d, found @ (0 | 1)] => Ok((u32::from_be_bytes([*a, *b, *c, *d]), *found == 1)),
        [_, _, _, _, _, other] => Err(CodecError::BadKind(*other)),
        short if short.len() < 6 => Err(CodecError::Truncated),
        _ => Err(CodecError::TrailingBytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{MAX_BODY, MAX_NAME};
    use crate::request::{MAX_AUTHOR, Request, decode_request, encode_request};

    #[test]
    fn the_request_and_its_frame_come_back_as_they_were_sent() -> Result<(), CodecError> {
        let request = Request::ServicePost { room: "r".repeat(MAX_NAME), key: "k".repeat(MAX_KEY), text: "t".repeat(MAX_BODY) };
        let mut bytes = encode_request(9, &request)?;
        assert_eq!(decode_request(&bytes)?, (9, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        bytes.push(0);
        assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));

        for found in [false, true] {
            let mut frame = encode_posted(7, found);
            assert_eq!(decode_posted(&frame)?, (7, found));
            assert!((0..frame.len()).all(|end| decode_posted(&frame[..end]).is_err()));
            frame.push(0);
            assert_eq!(decode_posted(&frame), Err(CodecError::TrailingBytes));
        }
        Ok(())
    }

    #[test]
    fn a_notice_comes_back_as_it_was_sent_and_every_field_but_the_text_must_be_there() -> Result<(), CodecError> {
        let notice = |person: &str, room: &str, key: &str| Request::ServiceNotify {
            person: person.to_owned(),
            room_name: room.to_owned(),
            key: key.to_owned(),
            text: String::new(),
        };
        let request = notice(&"p".repeat(MAX_AUTHOR), &"r".repeat(MAX_NAME), &"k".repeat(MAX_KEY));
        let mut bytes = encode_request(9, &request)?;
        assert_eq!(decode_request(&bytes)?, (9, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        bytes.push(0);
        assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));
        for request in [notice("", "r", "k"), notice("p", "", "k"), notice("p", "r", "")] {
            assert_eq!(encode_request(1, &request), Err(CodecError::FieldLength));
        }
        Ok(())
    }

    #[test]
    fn a_direct_message_comes_back_as_it_was_sent_and_names_someone_and_a_key() -> Result<(), CodecError> {
        let direct =
            |person: &str, key: &str, text: &str| Request::ServiceDirect { person: person.to_owned(), key: key.to_owned(), text: text.to_owned() };
        let request = direct(&"p".repeat(MAX_AUTHOR), &"k".repeat(MAX_KEY), &"t".repeat(MAX_BODY));
        let bytes = encode_request(9, &request)?;
        assert_eq!(decode_request(&bytes)?, (9, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        for request in [direct("", "k", "t"), direct("p", "", "t")] {
            assert_eq!(encode_request(1, &request), Err(CodecError::FieldLength));
        }
        Ok(())
    }

    #[test]
    fn a_key_or_a_room_of_no_length_or_too_much_is_not_sent() {
        let post = |room: &str, key: &str| Request::ServicePost { room: room.to_owned(), key: key.to_owned(), text: String::new() };
        for request in [post("", "k"), post("r", ""), post(&"r".repeat(MAX_NAME + 1), "k"), post("r", &"k".repeat(MAX_KEY + 1))] {
            assert_eq!(encode_request(1, &request), Err(CodecError::FieldLength));
        }
        assert!(valid_key("invoice-2041/a") && valid_key(&"k".repeat(MAX_KEY)));
        assert!(!valid_key("") && !valid_key(&"k".repeat(MAX_KEY + 1)) && !valid_key("two words") && !valid_key("caf\u{e9}"));
    }
}
