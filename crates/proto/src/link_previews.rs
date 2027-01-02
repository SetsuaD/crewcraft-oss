//! What is behind the links in messages (task T579, REQUIREMENTS 2.1): a page's title and what it says of itself. The server
//! looks, so the page never sees who reads the message, and only at the sites its operator lists. Announced by
//! `more::LINK_PREVIEWS`, which a server grants only when it has such a list.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `LinkPreviews` (`request::LINK_PREVIEWS`, tag 127): `u16 n (1 to MAX_ASKED) | n × str address (1 to
//!   MAX_ADDRESS)`.
//! - answered `Ok { cursor: 0 }` and then one frame: `u8 tag (198) | u32 id | u16 n | n × row`, a row for each address in the
//!   order asked: `u8 0` there is nothing to show, `u8 1` the server is looking: ask again later, or `u8 2 | str title (1 to
//!   MAX_TITLE) | str text (0 to MAX_TEXT)`.
//!
//! The server answers with what it knows and never waits for a page.

use crate::message::CodecError;
use crate::request::{read_array, read_string, read_u32, write_str};

/// The first byte of the frame.
pub const LINK_PREVIEWS_TAG: u8 = 198;
/// The most addresses in one request.
pub const MAX_ASKED: usize = 50;
/// The longest address, in bytes.
pub const MAX_ADDRESS: usize = 2048;
/// The longest title, in bytes: 200 characters of any script.
pub const MAX_TITLE: usize = 800;
/// The longest text, in bytes: 300 characters of any script.
pub const MAX_TEXT: usize = 1200;

/// What a page says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub title: String,
    /// What the page is about; often empty.
    pub text: String,
}

/// What the server says about one address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Looked {
    /// The site is not on the server's list, or its page could not be read.
    Nothing,
    /// The server is looking: ask again later.
    Waiting,
    Found(Preview),
}

pub(crate) fn write_ask(out: &mut Vec<u8>, addresses: &[String]) -> Result<(), CodecError> {
    if addresses.is_empty() {
        return Err(CodecError::FieldLength);
    }
    write_count(out, addresses.len())?;
    addresses.iter().try_for_each(|address| write_str(out, address, 1, MAX_ADDRESS))
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<Vec<String>, CodecError> {
    let count = read_count(bytes, pos)?;
    if count == 0 {
        return Err(CodecError::FieldLength);
    }
    (0..count).map(|_| read_string(bytes, pos, 1, MAX_ADDRESS)).collect()
}

fn write_count(out: &mut Vec<u8>, count: usize) -> Result<(), CodecError> {
    let count = u16::try_from(count).ok().filter(|count| usize::from(*count) <= MAX_ASKED).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

fn read_count(bytes: &[u8], pos: &mut usize) -> Result<usize, CodecError> {
    let count = usize::from(u16::from_be_bytes(read_array(bytes, pos)?));
    if count <= MAX_ASKED { Ok(count) } else { Err(CodecError::FieldLength) }
}

/// The frame that answers request `id`.
pub fn encode_looked(id: u32, rows: &[Looked]) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![LINK_PREVIEWS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_count(&mut out, rows.len())?;
    for row in rows {
        match row {
            Looked::Nothing => out.push(0),
            Looked::Waiting => out.push(1),
            Looked::Found(Preview { title, text }) => {
                out.push(2);
                write_str(&mut out, title, 1, MAX_TITLE)?;
                write_str(&mut out, text, 0, MAX_TEXT)?;
            }
        }
    }
    Ok(out)
}

/// The id and the rows of a frame.
pub fn decode_looked(bytes: &[u8]) -> Result<(u32, Vec<Looked>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array(bytes, &mut pos)?;
    if tag != LINK_PREVIEWS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = read_count(bytes, &mut pos)?;
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        let [kind] = read_array(bytes, &mut pos)?;
        rows.push(match kind {
            0 => Looked::Nothing,
            1 => Looked::Waiting,
            2 => {
                let title = read_string(bytes, &mut pos, 1, MAX_TITLE)?;
                Looked::Found(Preview { title, text: read_string(bytes, &mut pos, 0, MAX_TEXT)? })
            }
            other => return Err(CodecError::BadKind(other)),
        });
    }
    if pos == bytes.len() { Ok((id, rows)) } else { Err(CodecError::TrailingBytes) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_longest_question_and_answer_fit_a_frame_and_longer_ones_are_refused() -> Result<(), CodecError> {
        let asked = Request::LinkPreviews(vec!["a".repeat(MAX_ADDRESS); MAX_ASKED]);
        let bytes = encode_request(7, &asked)?;
        assert!(frame::encode(&bytes).is_ok());
        assert_eq!(decode_request(&bytes)?, (7, asked));
        for refused in [vec![], vec![String::new()], vec!["a".repeat(MAX_ADDRESS + 1)], vec!["a".to_owned(); MAX_ASKED + 1]] {
            assert_eq!(encode_request(7, &Request::LinkPreviews(refused)), Err(CodecError::FieldLength));
        }

        let longest = Looked::Found(Preview { title: "t".repeat(MAX_TITLE), text: "x".repeat(MAX_TEXT) });
        let mut rows = vec![longest; MAX_ASKED - 2];
        rows.extend([Looked::Nothing, Looked::Waiting]);
        let bytes = encode_looked(7, &rows)?;
        assert!(frame::encode(&bytes).is_ok());
        assert_eq!(decode_looked(&bytes)?, (7, rows));
        for end in 0..bytes.len() {
            assert!(decode_looked(&bytes[..end]).is_err());
        }
        Ok(())
    }
}
