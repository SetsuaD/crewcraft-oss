//! The files in all of a person's rooms, page after page (task T493).
//!
//! Owns: what the Files area asks for and the frame with one page of files. Announced by `more::FILE_PAGES`. Used by the
//! server's connection and by the client's session. `ListFiles` stays for older clients: its one list ends at
//! `MAX_LISTED_FILES`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `place` is `u64 sent_ms | str room | u64 cursor |
//! u16 nth`):
//! - request `FindFiles` (`request::FIND_FILES`, tag 92): `str text (0 to MAX_QUERY) | u8 kind | str room (0 to MAX_NAME) | u8
//!   after | [place]`. `text` is looked for in a file's name, its room's name and who sent it; an empty one finds every file.
//!   `kind` 0 is every file, 1 pictures, 2 all others; an empty `room` asks for all rooms. `after` 1 asks for what comes after
//!   the file at that place, the last one of the page before. Answered `Ok { cursor: n }` and then one page frame: `u8 tag
//!   (167) | u32 id | u8 more | u8 n | n × (place | 16 file | str sender | str name | u64 size)`, in the order of
//!   `Place`. `more` 1 says there are more.

use std::cmp::Reverse;

use crate::find::Place as Message;
use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_FILE_NAME, MAX_QUERY, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a page frame.
pub const PAGE_TAG: u8 = 167;
/// The most files one frame holds.
pub const MAX_PAGE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    All,
    Images,
    /// Everything that is not a picture.
    Documents,
}

/// Where a file stands in the list: with its message, the newest first, and in the order the message has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub message: Message,
    /// Which of the message's files it is.
    pub nth: u16,
}

impl Place {
    /// What the list is sorted by.
    pub fn order(&self) -> ((Reverse<u64>, &str, Reverse<u64>), u16) {
        (self.message.order(), self.nth)
    }
}

/// What the Files area asks for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ask {
    pub text: String,
    pub kind: Kind,
    /// Only this room.
    pub room: Option<String>,
    /// What comes after this file; the first page otherwise.
    pub after: Option<Place>,
}

/// One file of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagedFile {
    pub place: Place,
    pub file: [u8; 16],
    /// Who sent it; empty when the server does not know.
    pub sender: String,
    pub name: String,
    pub size: u64,
}

fn write_place(out: &mut Vec<u8>, place: &Place) -> Result<(), CodecError> {
    out.extend_from_slice(&place.message.sent_ms.to_be_bytes());
    write_str(out, &place.message.room, 1, MAX_NAME)?;
    out.extend_from_slice(&place.message.cursor.to_be_bytes());
    out.extend_from_slice(&place.nth.to_be_bytes());
    Ok(())
}

fn read_place(bytes: &[u8], pos: &mut usize) -> Result<Place, CodecError> {
    let message = Message { sent_ms: read_u64(bytes, pos)?, room: read_string(bytes, pos, 1, MAX_NAME)?, cursor: read_u64(bytes, pos)? };
    Ok(Place { message, nth: u16::from_be_bytes(read_array(bytes, pos)?) })
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &Ask) -> Result<(), CodecError> {
    write_str(out, &ask.text, 0, MAX_QUERY)?;
    out.push(ask.kind as u8);
    match &ask.room {
        Some(room) => write_str(out, room, 1, MAX_NAME)?,
        None => write_str(out, "", 0, 0)?,
    }
    out.push(u8::from(ask.after.is_some()));
    ask.after.as_ref().map_or(Ok(()), |place| write_place(out, place))
}

pub(crate) fn read_kind(bytes: &[u8], pos: &mut usize) -> Result<Kind, CodecError> {
    match read_array(bytes, pos)? {
        [0] => Ok(Kind::All),
        [1] => Ok(Kind::Images),
        [2] => Ok(Kind::Documents),
        [other] => Err(CodecError::BadKind(other)),
    }
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    let text = read_string(bytes, pos, 0, MAX_QUERY)?;
    let kind = read_kind(bytes, pos)?;
    let room = Some(read_string(bytes, pos, 0, MAX_NAME)?).filter(|room| !room.is_empty());
    let after = if read_bool(bytes, pos)? { Some(read_place(bytes, pos)?) } else { None };
    Ok(Ask { text, kind, room, after })
}

/// The page frame answering `FindFiles` request `id`. `FieldLength` for more than `MAX_PAGE`, and for files out of order.
pub fn encode_page(id: u32, more: bool, files: &[PagedFile]) -> Result<Vec<u8>, CodecError> {
    check(files)?;
    let mut out = vec![PAGE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(more));
    out.push(files.len() as u8);
    for file in files {
        write_place(&mut out, &file.place)?;
        out.extend_from_slice(&file.file);
        write_str(&mut out, &file.sender, 0, MAX_AUTHOR)?;
        write_str(&mut out, &file.name, 1, MAX_FILE_NAME)?;
        out.extend_from_slice(&file.size.to_be_bytes());
    }
    Ok(out)
}

/// Read exactly one page frame: its request id, whether there are more files, and the files.
pub fn decode_page(bytes: &[u8]) -> Result<(u32, bool, Vec<PagedFile>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != PAGE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, more) = (read_u32(bytes, &mut pos)?, read_bool(bytes, &mut pos)?);
    let [count] = read_array::<1>(bytes, &mut pos)?;
    let mut files = Vec::new();
    for _ in 0..count {
        files.push(PagedFile {
            place: read_place(bytes, &mut pos)?,
            file: read_array(bytes, &mut pos)?,
            sender: read_string(bytes, &mut pos, 0, MAX_AUTHOR)?,
            name: read_string(bytes, &mut pos, 1, MAX_FILE_NAME)?,
            size: read_u64(bytes, &mut pos)?,
        });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check(&files)?;
    Ok((id, more, files))
}

fn check(files: &[PagedFile]) -> Result<(), CodecError> {
    let in_order = files.iter().zip(files.iter().skip(1)).all(|(one, next)| one.place.order() < next.place.order());
    if in_order && files.len() <= MAX_PAGE { Ok(()) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn file(sent_ms: u64, room: &str, cursor: u64, nth: u16) -> PagedFile {
        let place = Place { message: Message { sent_ms, room: room.into(), cursor }, nth };
        PagedFile { place, file: [7; 16], sender: "bo".into(), name: "plan.pdf".into(), size: 1 << 40 }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let asks = [
            Ask::default(),
            Ask { text: "plan".into(), kind: Kind::Images, room: Some("general".into()), after: None },
            Ask { text: String::new(), kind: Kind::Documents, room: None, after: Some(file(5, "general", 9, 300).place) },
        ];
        for ask in asks {
            let request = Request::FindFiles(ask);
            let bytes = encode_request(2, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (2, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let files = vec![file(9, "b", 1, 0), file(8, "a", 7, 0), file(8, "a", 7, 1), file(8, "a", 6, 0)];
        let bytes = encode_page(4, true, &files).unwrap();
        assert_eq!(decode_page(&bytes).unwrap(), (4, true, files));
        assert!((0..bytes.len()).all(|end| decode_page(&bytes[..end]).is_err()));
        assert_eq!(decode_page(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
    }

    #[test]
    fn files_out_of_order_and_too_many_are_refused() {
        for wrong in [[file(1, "a", 1, 0), file(2, "a", 2, 0)], [file(1, "a", 1, 1), file(1, "a", 1, 0)], [file(1, "a", 1, 0), file(1, "a", 1, 0)]] {
            assert!(encode_page(1, false, &wrong).is_err());
        }
        let many: Vec<PagedFile> = (0..=MAX_PAGE as u16).map(|nth| file(1, "a", 1, nth)).collect();
        assert!(encode_page(1, false, &many).is_err());
        assert!(encode_page(1, false, &many[1..]).is_ok());
    }
}
