//! A service account reading a room it may read, and replying to one message there (T622a). Another program follows a
//! room's messages, such as the lines a person writes for it, and answers each once (docs/REQUIREMENTS.md 2.11).
//!
//! Owns: the read page, its rows and their bytes. Called by: the server's `connection` and `service_reads`, and a
//! service's client. Which rooms a service may read is the server's to decide; nothing here is a gate.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8). No feature bit announces these: only a service
//! account's connection may send them.
//! - request `ServiceRead` (`request::SERVICE_READ`, tag 67): `str room (1 to MAX_NAME) | u64 after`: the messages of
//!   the room that were posted, edited or deleted after the position `after` (0: from the start of what the service may
//!   read). Answered `Ok { cursor }`, the position to ask after next, and then one read page:
//!   `u8 tag (154) | u32 id | u64 from | u8 more | u16 n (at most MAX_ROWS) | n × row`.
//! - `row`: `u64 message | u64 changed | u32 revision | u64 posted_ms | u64 edited_ms | u8 flags | str author (1 to
//!   MAX_AUTHOR) | u64 parent | u64 quoted | str text (0 to MAX_BODY)`. `changed` rises strictly from row to row and is
//!   never below `message`. `flags` is 1 for a deleted message, plus 2 for one with files. `edited_ms`, `parent` and
//!   `quoted` are 0 for none. A deleted message has no text and no files.
//! - request `ServiceReply` (`request::SERVICE_REPLY`, tag 68): `str room (1 to MAX_NAME) | u64 quoted | str key (1 to
//!   MAX_KEY) | str text (0 to MAX_BODY)`: a message that quotes the one at `quoted`, made once for its key. Answered as
//!   `ServicePost` is (`service_post`).
//!
//! `from` is where the service's reading of this room began. A reader whose last position is below it has missed what
//! came between: its reading was ended and allowed again since.

use crate::message::{CodecError, MAX_BODY};
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a read page.
pub const READ_PAGE_TAG: u8 = 154;
/// The most rows in one page.
pub const MAX_ROWS: usize = 200;
/// The most bytes of rows in one page. One row always fits, and a page always fits a frame.
pub const MAX_ROW_BYTES: usize = 256 * 1024;

const DELETED: u8 = 1;
const FILES: u8 = 2;

/// One message as it is now.
#[derive(Clone, PartialEq, Eq)]
pub struct Row {
    /// The message's cursor in the room: its name for `ServiceReply`.
    pub message: u64,
    /// The position of its last change: the message itself, an edit or its deletion.
    pub changed: u64,
    /// How many times it was edited.
    pub revision: u32,
    pub posted_ms: u64,
    pub edited_ms: Option<u64>,
    pub deleted: bool,
    /// It has files. Their names and contents are not sent.
    pub files: bool,
    pub author: String,
    /// The message it answers in a thread.
    pub parent: Option<u64>,
    /// The message it quotes.
    pub quoted: Option<u64>,
    /// As its author wrote it, markup included.
    pub text: String,
}

/// Without what the message says, so that no log of a request shows it.
impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { message, changed, revision, deleted, .. } = self;
        f.debug_struct("Row").field("message", message).field("changed", changed).field("revision", revision).field("deleted", deleted).finish()
    }
}

impl Row {
    /// How many bytes the row takes in a page.
    pub fn encoded_len(&self) -> usize {
        // Six u64, the revision, the flags and two string lengths.
        6 * 8 + 4 + 1 + 2 * 2 + self.author.len() + self.text.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPage {
    /// Where the service's reading of this room began: nothing up to here is in any page.
    pub from: u64,
    /// More changes follow the last row: ask again after the answer's position.
    pub more: bool,
    pub rows: Vec<Row>,
}

/// Whether a row can be sent: the rules in the module's text that no single field shows.
fn check(row: &Row, before: u64) -> Result<(), CodecError> {
    let empty = row.text.is_empty() && !row.files;
    let ordered = row.message > 0 && row.changed >= row.message && row.changed > before;
    let earlier = |of: Option<u64>| of.is_none_or(|of| of > 0 && of < row.message);
    let edited = row.edited_ms != Some(0);
    if ordered && edited && (empty || !row.deleted) && earlier(row.parent) && earlier(row.quoted) { Ok(()) } else { Err(CodecError::FieldLength) }
}

/// Encode the read page answering `ServiceRead` request `id`.
pub fn encode_page(id: u32, page: &ReadPage) -> Result<Vec<u8>, CodecError> {
    if page.rows.len() > MAX_ROWS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![READ_PAGE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&page.from.to_be_bytes());
    out.push(u8::from(page.more));
    out.extend_from_slice(&(page.rows.len() as u16).to_be_bytes());
    let mut before = 0;
    for row in &page.rows {
        check(row, before)?;
        before = row.changed;
        out.extend_from_slice(&row.message.to_be_bytes());
        out.extend_from_slice(&row.changed.to_be_bytes());
        out.extend_from_slice(&row.revision.to_be_bytes());
        out.extend_from_slice(&row.posted_ms.to_be_bytes());
        out.extend_from_slice(&row.edited_ms.unwrap_or(0).to_be_bytes());
        out.push(if row.deleted { DELETED } else { 0 } | if row.files { FILES } else { 0 });
        write_str(&mut out, &row.author, 1, MAX_AUTHOR)?;
        out.extend_from_slice(&row.parent.unwrap_or(0).to_be_bytes());
        out.extend_from_slice(&row.quoted.unwrap_or(0).to_be_bytes());
        write_str(&mut out, &row.text, 0, MAX_BODY)?;
    }
    Ok(out)
}

/// Decode exactly one read page: its request's id and the page.
pub fn decode_page(bytes: &[u8]) -> Result<(u32, ReadPage), CodecError> {
    let mut pos = 0;
    let [tag] = read_array(bytes, &mut pos)?;
    if tag != READ_PAGE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let from = read_u64(bytes, &mut pos)?;
    let more = read_bool(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROWS {
        return Err(CodecError::FieldLength);
    }
    let some = |value: u64| (value != 0).then_some(value);
    let mut rows: Vec<Row> = Vec::new();
    for _ in 0..count {
        let message = read_u64(bytes, &mut pos)?;
        let changed = read_u64(bytes, &mut pos)?;
        let revision = read_u32(bytes, &mut pos)?;
        let posted_ms = read_u64(bytes, &mut pos)?;
        let edited_ms = some(read_u64(bytes, &mut pos)?);
        let [flags] = read_array(bytes, &mut pos)?;
        if flags & !(DELETED | FILES) != 0 {
            return Err(CodecError::BadKind(flags));
        }
        let author = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
        let parent = some(read_u64(bytes, &mut pos)?);
        let quoted = some(read_u64(bytes, &mut pos)?);
        let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
        let (deleted, files) = (flags & DELETED != 0, flags & FILES != 0);
        let row = Row { message, changed, revision, posted_ms, edited_ms, deleted, files, author, parent, quoted, text };
        check(&row, rows.last().map_or(0, |last| last.changed))?;
        rows.push(row);
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, ReadPage { from, more, rows }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::MAX_FRAME;
    use crate::message::MAX_NAME;
    use crate::request::{Request, decode_request, encode_request};
    use crate::service_post::MAX_KEY;

    fn row(message: u64, changed: u64) -> Row {
        Row {
            message,
            changed,
            revision: 0,
            posted_ms: 7,
            edited_ms: None,
            deleted: false,
            files: false,
            author: "ana@example.org".into(),
            parent: None,
            quoted: None,
            text: "2h, *Smith*".into(),
        }
    }

    #[test]
    fn a_page_comes_back_as_it_was_sent_and_no_part_of_it_does() -> Result<(), CodecError> {
        let edited = Row { revision: 2, edited_ms: Some(9), files: true, parent: Some(1), quoted: Some(2), ..row(5, 9) };
        let deleted = Row { deleted: true, text: String::new(), ..row(4, 10) };
        let page = ReadPage { from: 3, more: true, rows: vec![row(6, 6), edited, deleted] };
        let mut bytes = encode_page(7, &page)?;
        assert_eq!(decode_page(&bytes)?, (7, page.clone()));
        assert!((0..bytes.len()).all(|end| decode_page(&bytes[..end]).is_err()));
        let header = 1 + 4 + 8 + 1 + 2;
        assert_eq!(bytes.len() - header, page.rows.iter().map(Row::encoded_len).sum::<usize>());
        bytes.push(0);
        assert_eq!(decode_page(&bytes), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn a_row_that_contradicts_itself_or_the_order_is_neither_sent_nor_read() -> Result<(), CodecError> {
        let refused = |rows: Vec<Row>| encode_page(1, &ReadPage { from: 0, more: false, rows }) == Err(CodecError::FieldLength);
        assert!(refused(vec![row(5, 4)]), "changed before it was posted");
        assert!(refused(vec![row(3, 6), row(4, 6)]), "two changes at one position");
        assert!(refused(vec![Row { deleted: true, ..row(5, 6) }]), "a deleted message that still says something");
        assert!(refused(vec![Row { deleted: true, files: true, text: String::new(), ..row(5, 6) }]), "a deleted message with files");
        assert!(refused(vec![Row { quoted: Some(5), ..row(5, 5) }]) && refused(vec![Row { parent: Some(8), ..row(5, 5) }]));
        assert!(refused((1..=MAX_ROWS as u64 + 1).map(|at| row(at, at)).collect()));
        // The reader checks the same: here the deleted flag is set on a message that has text.
        let mut bytes = encode_page(1, &ReadPage { from: 0, more: false, rows: vec![row(5, 5)] })?;
        let flags = 1 + 4 + 8 + 1 + 2 + 8 + 8 + 4 + 8 + 8;
        bytes[flags] = DELETED;
        assert_eq!(decode_page(&bytes), Err(CodecError::FieldLength));
        bytes[flags] = 4;
        assert_eq!(decode_page(&bytes), Err(CodecError::BadKind(4)));
        Ok(())
    }

    #[test]
    fn the_largest_row_fits_a_page_and_the_largest_page_fits_a_frame() -> Result<(), CodecError> {
        let largest = Row { author: "a".repeat(MAX_AUTHOR), text: "t".repeat(MAX_BODY), ..row(1, 1) };
        assert!(largest.encoded_len() <= MAX_ROW_BYTES);
        const { assert!(MAX_ROW_BYTES < MAX_FRAME / 2) };
        Ok(())
    }

    #[test]
    fn the_requests_come_back_as_they_were_sent() -> Result<(), CodecError> {
        let read = Request::ServiceRead { room: "r".repeat(MAX_NAME), after: 9 };
        let reply = Request::ServiceReply { room: "r".into(), quoted: 4, key: "k".repeat(MAX_KEY), text: "t".repeat(MAX_BODY) };
        for request in [read, reply] {
            let mut bytes = encode_request(3, &request)?;
            assert_eq!(decode_request(&bytes)?, (3, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));
        }
        let unnamed = Request::ServiceReply { room: "r".into(), quoted: 4, key: String::new(), text: "t".into() };
        assert_eq!(encode_request(1, &unnamed), Err(CodecError::FieldLength));
        Ok(())
    }
}
