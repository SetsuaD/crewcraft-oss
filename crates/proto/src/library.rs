//! A room's library: folders, and documents with their versions (task T541, REQUIREMENTS 2.14). Announced by
//! `more::LIBRARIES`.
//!
//! Owns: the five requests' fields, the page, versions and found frames and their limits. Used by the server's `library`, which also
//! keeps a `Change` in the journal as it is on the wire, and by the client's session. What may be a name is
//! `server-core::durable::valid_file_name`; the bytes of a document go through `UploadBegin` and `Download` like any file.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8). An entry's number is `u32`, never used again in its
//! room; 0 is the top of the library, where a folder is asked for.
//! - request `Library` with `Ask::Folder` (`request::LIST_FOLDER`, tag 104): `str room | u8 bin | u32 folder | u8 after |
//!   [place]`. `bin` 1 asks for what was deleted, with `folder` 0. `place` is `u8 document | str name | u32 entry`: the last
//!   one of the page before. Answered `Ok { cursor: n }` and one page frame: `u8 tag (178) | u32 id | u8 k | k × (u32 folder |
//!   str name) | u8 more | u8 n | n × entry`: the folders from the top to the one asked for, and what is in it, folders first
//!   and each by name whatever the case. `entry` is `u32 number | str name | str by | u64 at_ms | u8 document | [u16 version |
//!   16 file | u64 size] | u8 deleted | [u64 at_ms | str by]`: who made it or its last version, and when.
//! - request `Library` with `Ask::Versions` (`request::LIST_DOCUMENT`, tag 105): `str room | u32 entry`, answered `Ok { cursor:
//!   n }` and one versions frame: `u8 tag (179) | u32 id | u8 n | n × (u16 number | 16 file | u64 size | str by | u64 at_ms)`, the
//!   newest first.
//! - request `Library` with `Ask::Change` (`request::CHANGE_LIBRARY`, tag 106): `str room | change`, answered `Ok { cursor }`
//!   with the number of the entry. `change` is a `u8` and: 1 new folder `u32 folder | str name`; 2 new document `u32 folder | str
//!   name | 16 file`; 3 new version `u32 entry | u16 seen | 16 file`; 4 rename `u32 entry | str name`; 5 move `u32 entry | u32
//!   folder`; 6 delete `u32 entry`; 7 restore `u32 entry`. `file` is the person's own upload to the room, or a file they can
//!   read, which is copied; `seen` is the number of the last version they know of.
//! - request `Library` with `Ask::Take` (`request::TAKE_FILE`, tag 107, task T543): `str room | 16 file | str name`, answered `Ok
//!   { cursor: 0 }` and an id frame (133) like `UploadFinish`: the id of a copy of a file the person can read, called `name`,
//!   which is theirs to post in `room` as if they had uploaded it.
//! - request `Library` with `Ask::Find` (`request::FIND_DOCUMENTS`, tag 108, task T546): `str text (0 to MAX_QUERY) | u8 kind |
//!   str room (0 to MAX_NAME) | u8 after | [u64 at_ms | str room | u32 entry]`, as `file_pages` asks for the files of messages:
//!   `text` is looked for in a document's name, the names of the folders it is in, its room's name and who made its last
//!   version. Answered `Ok { cursor: n }` and one found frame: `u8 tag (180) | u32 id | u8 more | u8 n | n × (str room | u8 k |
//!   k × (u32 folder | str name) | entry)`, the document changed last first: the folders it is in, and it.
//! - request `Library` with `Ask::Share` (`request::SHARE_DOCUMENT`, tag 109, task T544): see `library_shares`.

use std::cmp::Reverse;

use crate::file_pages::{Kind, read_kind};
use crate::library_shares;
use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_FILE_NAME, MAX_QUERY, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a page frame.
pub const PAGE_TAG: u8 = 178;
/// The first byte of a versions frame.
pub const VERSIONS_TAG: u8 = 179;
/// The first byte of a found frame.
pub const FOUND_TAG: u8 = 180;
/// The most documents a found frame holds.
pub const MAX_FOUND: usize = 50;
/// The top of the library, as a folder.
pub const TOP: u32 = 0;
/// The most entries one frame holds.
pub const MAX_PAGE: usize = 100;
/// How deep folders go.
pub const MAX_DEPTH: usize = 10;
/// The most versions kept of a document.
pub const MAX_VERSIONS: usize = 50;

/// Where an entry stands in its page: folders first, then by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub document: bool,
    pub name: String,
    pub entry: u32,
}

impl Place {
    /// What a page is sorted by.
    pub fn order(&self) -> (bool, String, &str, u32) {
        (self.document, self.name.to_lowercase(), &self.name, self.entry)
    }
}

/// Which entries of a library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// Those in this folder.
    Folder(u32),
    /// Those that were deleted.
    Bin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Folder {
        room: String,
        at: Where,
        after: Option<Place>,
    },
    Versions {
        room: String,
        entry: u32,
    },
    Change {
        room: String,
        change: Change,
    },
    /// A copy of a file the person can read, called `name`, for a message of theirs in `room`.
    Take {
        room: String,
        file: [u8; 16],
        name: String,
    },
    /// Documents in the libraries of all the person's rooms.
    Find(Find),
    /// Links to one document (task T544).
    Share(library_shares::Ask),
}

/// Which documents.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Find {
    pub text: String,
    pub kind: Kind,
    /// Only this room.
    pub room: Option<String>,
    /// What comes after this one; the first page otherwise.
    pub after: Option<Spot>,
}

/// Where a document stands among those found: the one changed last first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub at_ms: u64,
    pub room: String,
    pub entry: u32,
}

impl Spot {
    /// What they are sorted by.
    pub fn order(&self) -> (Reverse<u64>, &str, u32) {
        (Reverse(self.at_ms), &self.room, self.entry)
    }
}

/// A document of a room's library, and the folders from the top to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundDocument {
    pub room: String,
    pub path: Vec<(u32, String)>,
    pub entry: Entry,
}

impl FoundDocument {
    pub fn spot(&self) -> Spot {
        Spot { at_ms: self.entry.at_ms, room: self.room.clone(), entry: self.entry.entry }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    NewFolder { folder: u32, name: String },
    NewDocument { folder: u32, name: String, file: [u8; 16] },
    NewVersion { entry: u32, seen: u16, file: [u8; 16] },
    Rename { entry: u32, name: String },
    Move { entry: u32, folder: u32 },
    Delete { entry: u32 },
    Restore { entry: u32 },
}

/// One folder or document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub entry: u32,
    pub name: String,
    /// Who made it, or its last version, and when.
    pub by: String,
    pub at_ms: u64,
    /// The last version; `None` for a folder.
    pub document: Option<Document>,
    /// When it was deleted, and by whom.
    pub deleted: Option<(u64, String)>,
}

impl Entry {
    pub fn place(&self) -> Place {
        Place { document: self.document.is_some(), name: self.name.clone(), entry: self.entry }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Document {
    pub version: u16,
    pub file: [u8; 16],
    pub size: u64,
}

/// One page of a folder, or of the bin.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    /// The folders from the top to this one, with their names.
    pub path: Vec<(u32, String)>,
    pub entries: Vec<Entry>,
    pub more: bool,
}

/// One version of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub number: u16,
    pub file: [u8; 16],
    pub size: u64,
    pub by: String,
    pub at_ms: u64,
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &Ask) -> Result<(), CodecError> {
    match ask {
        Ask::Folder { room, at, after } => {
            write_str(out, room, 1, MAX_NAME)?;
            let (bin, folder) = match at {
                Where::Folder(folder) => (0, *folder),
                Where::Bin => (1, TOP),
            };
            out.push(bin);
            out.extend_from_slice(&folder.to_be_bytes());
            out.push(u8::from(after.is_some()));
            if let Some(Place { document, name, entry }) = after {
                out.push(u8::from(*document));
                write_str(out, name, 1, MAX_FILE_NAME)?;
                out.extend_from_slice(&entry.to_be_bytes());
            }
            Ok(())
        }
        Ask::Versions { room, entry } => {
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&entry.to_be_bytes());
            Ok(())
        }
        Ask::Change { room, change } => {
            write_str(out, room, 1, MAX_NAME)?;
            write_change(out, change)
        }
        Ask::Take { room, file, name } => {
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(file);
            write_str(out, name, 1, MAX_FILE_NAME)
        }
        Ask::Find(Find { text, kind, room, after }) => {
            write_str(out, text, 0, MAX_QUERY)?;
            out.push(*kind as u8);
            match room {
                Some(room) => write_str(out, room, 1, MAX_NAME)?,
                None => write_str(out, "", 0, 0)?,
            }
            out.push(u8::from(after.is_some()));
            if let Some(Spot { at_ms, room, entry }) = after {
                out.extend_from_slice(&at_ms.to_be_bytes());
                write_str(out, room, 1, MAX_NAME)?;
                out.extend_from_slice(&entry.to_be_bytes());
            }
            Ok(())
        }
        Ask::Share(ask) => library_shares::write_ask(out, ask),
    }
}

pub(crate) fn read_folder(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    let room = read_string(bytes, pos, 1, MAX_NAME)?;
    let (bin, folder) = (read_bool(bytes, pos)?, read_u32(bytes, pos)?);
    let at = match (bin, folder) {
        (false, folder) => Where::Folder(folder),
        (true, TOP) => Where::Bin,
        (true, _) => return Err(CodecError::BadKind(1)),
    };
    let after = if read_bool(bytes, pos)? {
        Some(Place { document: read_bool(bytes, pos)?, name: read_string(bytes, pos, 1, MAX_FILE_NAME)?, entry: read_u32(bytes, pos)? })
    } else {
        None
    };
    Ok(Ask::Folder { room, at, after })
}

pub(crate) fn read_versions_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    Ok(Ask::Versions { room: read_string(bytes, pos, 1, MAX_NAME)?, entry: read_u32(bytes, pos)? })
}

pub(crate) fn read_change_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    Ok(Ask::Change { room: read_string(bytes, pos, 1, MAX_NAME)?, change: read_change(bytes, pos)? })
}

pub(crate) fn read_take(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    Ok(Ask::Take { room: read_string(bytes, pos, 1, MAX_NAME)?, file: read_array(bytes, pos)?, name: read_string(bytes, pos, 1, MAX_FILE_NAME)? })
}

pub(crate) fn read_find(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    let (text, kind) = (read_string(bytes, pos, 0, MAX_QUERY)?, read_kind(bytes, pos)?);
    let room = Some(read_string(bytes, pos, 0, MAX_NAME)?).filter(|room| !room.is_empty());
    let after = if read_bool(bytes, pos)? {
        Some(Spot { at_ms: read_u64(bytes, pos)?, room: read_string(bytes, pos, 1, MAX_NAME)?, entry: read_u32(bytes, pos)? })
    } else {
        None
    };
    Ok(Ask::Find(Find { text, kind, room, after }))
}

/// A change, on the wire and in the server's journal.
pub fn write_change(out: &mut Vec<u8>, change: &Change) -> Result<(), CodecError> {
    match change {
        Change::NewFolder { folder, name } => {
            out.push(1);
            out.extend_from_slice(&folder.to_be_bytes());
            write_str(out, name, 1, MAX_FILE_NAME)?;
        }
        Change::NewDocument { folder, name, file } => {
            out.push(2);
            out.extend_from_slice(&folder.to_be_bytes());
            write_str(out, name, 1, MAX_FILE_NAME)?;
            out.extend_from_slice(file);
        }
        Change::NewVersion { entry, seen, file } => {
            out.push(3);
            out.extend_from_slice(&entry.to_be_bytes());
            out.extend_from_slice(&seen.to_be_bytes());
            out.extend_from_slice(file);
        }
        Change::Rename { entry, name } => {
            out.push(4);
            out.extend_from_slice(&entry.to_be_bytes());
            write_str(out, name, 1, MAX_FILE_NAME)?;
        }
        Change::Move { entry, folder } => {
            out.push(5);
            out.extend_from_slice(&entry.to_be_bytes());
            out.extend_from_slice(&folder.to_be_bytes());
        }
        Change::Delete { entry } => {
            out.push(6);
            out.extend_from_slice(&entry.to_be_bytes());
        }
        Change::Restore { entry } => {
            out.push(7);
            out.extend_from_slice(&entry.to_be_bytes());
        }
    }
    Ok(())
}

pub fn read_change(bytes: &[u8], pos: &mut usize) -> Result<Change, CodecError> {
    let [kind] = read_array(bytes, pos)?;
    let number = read_u32(bytes, pos)?;
    Ok(match kind {
        1 => Change::NewFolder { folder: number, name: read_string(bytes, pos, 1, MAX_FILE_NAME)? },
        2 => Change::NewDocument { folder: number, name: read_string(bytes, pos, 1, MAX_FILE_NAME)?, file: read_array(bytes, pos)? },
        3 => Change::NewVersion { entry: number, seen: u16::from_be_bytes(read_array(bytes, pos)?), file: read_array(bytes, pos)? },
        4 => Change::Rename { entry: number, name: read_string(bytes, pos, 1, MAX_FILE_NAME)? },
        5 => Change::Move { entry: number, folder: read_u32(bytes, pos)? },
        6 => Change::Delete { entry: number },
        7 => Change::Restore { entry: number },
        other => return Err(CodecError::BadKind(other)),
    })
}

/// The page frame answering `Library` request `id`. `FieldLength` for a path deeper than `MAX_DEPTH`, more than `MAX_PAGE`
/// entries, or entries out of order.
pub fn encode_page(id: u32, page: &Page) -> Result<Vec<u8>, CodecError> {
    check_page(page)?;
    let mut out = vec![PAGE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_path(&mut out, &page.path)?;
    out.push(u8::from(page.more));
    out.push(u8::try_from(page.entries.len()).map_err(|_| CodecError::FieldLength)?);
    for entry in &page.entries {
        write_entry(&mut out, entry)?;
    }
    Ok(out)
}

fn write_path(out: &mut Vec<u8>, path: &[(u32, String)]) -> Result<(), CodecError> {
    out.push(u8::try_from(path.len()).map_err(|_| CodecError::FieldLength)?);
    for (folder, name) in path {
        out.extend_from_slice(&folder.to_be_bytes());
        write_str(out, name, 1, MAX_FILE_NAME)?;
    }
    Ok(())
}

fn read_path(bytes: &[u8], pos: &mut usize) -> Result<Vec<(u32, String)>, CodecError> {
    let [deep] = read_array(bytes, pos)?;
    (0..deep).map(|_| Ok((read_u32(bytes, pos)?, read_string(bytes, pos, 1, MAX_FILE_NAME)?))).collect()
}

fn write_entry(out: &mut Vec<u8>, entry: &Entry) -> Result<(), CodecError> {
    out.extend_from_slice(&entry.entry.to_be_bytes());
    write_str(out, &entry.name, 1, MAX_FILE_NAME)?;
    write_str(out, &entry.by, 1, MAX_AUTHOR)?;
    out.extend_from_slice(&entry.at_ms.to_be_bytes());
    out.push(u8::from(entry.document.is_some()));
    if let Some(Document { version, file, size }) = &entry.document {
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(file);
        out.extend_from_slice(&size.to_be_bytes());
    }
    out.push(u8::from(entry.deleted.is_some()));
    if let Some((at_ms, by)) = &entry.deleted {
        out.extend_from_slice(&at_ms.to_be_bytes());
        write_str(out, by, 1, MAX_AUTHOR)?;
    }
    Ok(())
}

fn read_entry(bytes: &[u8], pos: &mut usize) -> Result<Entry, CodecError> {
    Ok(Entry {
        entry: read_u32(bytes, pos)?,
        name: read_string(bytes, pos, 1, MAX_FILE_NAME)?,
        by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
        at_ms: read_u64(bytes, pos)?,
        document: if read_bool(bytes, pos)? {
            Some(Document { version: u16::from_be_bytes(read_array(bytes, pos)?), file: read_array(bytes, pos)?, size: read_u64(bytes, pos)? })
        } else {
            None
        },
        deleted: if read_bool(bytes, pos)? { Some((read_u64(bytes, pos)?, read_string(bytes, pos, 1, MAX_AUTHOR)?)) } else { None },
    })
}

/// Decode exactly one page frame: its request id and the page.
pub fn decode_page(bytes: &[u8]) -> Result<(u32, Page), CodecError> {
    let pos = &mut 0;
    let [tag] = read_array(bytes, pos)?;
    if tag != PAGE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, pos)?;
    let mut page = Page { path: read_path(bytes, pos)?, more: read_bool(bytes, pos)?, entries: Vec::new() };
    let [count] = read_array(bytes, pos)?;
    for _ in 0..count {
        page.entries.push(read_entry(bytes, pos)?);
    }
    if *pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_page(&page)?;
    Ok((id, page))
}

fn check_page(page: &Page) -> Result<(), CodecError> {
    let sorted = page.entries.windows(2).all(|two| matches!(two, [one, next] if one.place().order() < next.place().order()));
    if sorted && page.path.len() <= MAX_DEPTH && page.entries.len() <= MAX_PAGE { Ok(()) } else { Err(CodecError::FieldLength) }
}

/// The found frame answering `Library` request `id`. `FieldLength` for more than `MAX_FOUND`, for documents out of order, and
/// for a folder.
pub fn encode_found(id: u32, more: bool, found: &[FoundDocument]) -> Result<Vec<u8>, CodecError> {
    check_found(found)?;
    let mut out = vec![FOUND_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(more));
    out.push(u8::try_from(found.len()).map_err(|_| CodecError::FieldLength)?);
    for FoundDocument { room, path, entry } in found {
        write_str(&mut out, room, 1, MAX_NAME)?;
        write_path(&mut out, path)?;
        write_entry(&mut out, entry)?;
    }
    Ok(out)
}

/// Decode exactly one found frame: its request id, whether there are more, and the documents.
pub fn decode_found(bytes: &[u8]) -> Result<(u32, bool, Vec<FoundDocument>), CodecError> {
    let pos = &mut 0;
    let [tag] = read_array(bytes, pos)?;
    if tag != FOUND_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, more) = (read_u32(bytes, pos)?, read_bool(bytes, pos)?);
    let [count] = read_array(bytes, pos)?;
    let mut found = Vec::new();
    for _ in 0..count {
        found.push(FoundDocument { room: read_string(bytes, pos, 1, MAX_NAME)?, path: read_path(bytes, pos)?, entry: read_entry(bytes, pos)? });
    }
    if *pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_found(&found)?;
    Ok((id, more, found))
}

fn check_found(found: &[FoundDocument]) -> Result<(), CodecError> {
    let sorted = found.windows(2).all(|two| matches!(two, [one, next] if one.spot().order() < next.spot().order()));
    let documents = found.iter().all(|found| found.entry.document.is_some() && found.path.len() <= MAX_DEPTH);
    if sorted && documents && found.len() <= MAX_FOUND { Ok(()) } else { Err(CodecError::FieldLength) }
}

/// The versions frame answering `Library` request `id`. `FieldLength` for none or more than `MAX_VERSIONS`, or when the newest
/// is not the first.
pub fn encode_versions(id: u32, versions: &[Version]) -> Result<Vec<u8>, CodecError> {
    check_versions(versions)?;
    let mut out = vec![VERSIONS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::try_from(versions.len()).map_err(|_| CodecError::FieldLength)?);
    for version in versions {
        out.extend_from_slice(&version.number.to_be_bytes());
        out.extend_from_slice(&version.file);
        out.extend_from_slice(&version.size.to_be_bytes());
        write_str(&mut out, &version.by, 1, MAX_AUTHOR)?;
        out.extend_from_slice(&version.at_ms.to_be_bytes());
    }
    Ok(out)
}

/// Decode exactly one versions frame: its request id and the versions.
pub fn decode_versions(bytes: &[u8]) -> Result<(u32, Vec<Version>), CodecError> {
    let pos = &mut 0;
    let [tag] = read_array(bytes, pos)?;
    if tag != VERSIONS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, pos)?;
    let [count] = read_array(bytes, pos)?;
    let mut versions = Vec::new();
    for _ in 0..count {
        versions.push(Version {
            number: u16::from_be_bytes(read_array(bytes, pos)?),
            file: read_array(bytes, pos)?,
            size: read_u64(bytes, pos)?,
            by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
            at_ms: read_u64(bytes, pos)?,
        });
    }
    if *pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_versions(&versions)?;
    Ok((id, versions))
}

fn check_versions(versions: &[Version]) -> Result<(), CodecError> {
    let sorted = versions.windows(2).all(|two| matches!(two, [one, next] if one.number > next.number));
    if sorted && (1..=MAX_VERSIONS).contains(&versions.len()) { Ok(()) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn every_request_round_trips_and_a_cut_or_a_longer_one_does_not() {
        let room = || "site".to_owned();
        let file = [7; 16];
        let place = Place { document: true, name: "Plan.pdf".into(), entry: 9 };
        let mut asks = vec![
            Ask::Folder { room: room(), at: Where::Folder(3), after: Some(place) },
            Ask::Folder { room: room(), at: Where::Bin, after: None },
            Ask::Versions { room: room(), entry: 9 },
            Ask::Take { room: room(), file, name: "Plan.pdf".into() },
            Ask::Find(Find::default()),
            Ask::Find(Find {
                text: "plan".into(),
                kind: Kind::Documents,
                room: Some(room()),
                after: Some(Spot { at_ms: 1, room: room(), entry: 9 }),
            }),
        ];
        let changes = [
            Change::NewFolder { folder: TOP, name: "Plans".into() },
            Change::NewDocument { folder: 3, name: "Plan.pdf".into(), file },
            Change::NewVersion { entry: 9, seen: 4, file },
            Change::Rename { entry: 9, name: "Old plan.pdf".into() },
            Change::Move { entry: 9, folder: 5 },
            Change::Delete { entry: 9 },
            Change::Restore { entry: 9 },
        ];
        asks.extend(changes.map(|change| Ask::Change { room: room(), change }));
        for ask in asks {
            let request = Request::Library(ask);
            let bytes = encode_request(3, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((3, request)));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert!(decode_request(&[bytes.as_slice(), &[0]].concat()).is_err());
        }
    }

    #[test]
    fn the_frames_round_trip_and_the_largest_ones_fit() {
        let entry = |entry: u32, name: &str, document| Entry {
            entry,
            name: name.into(),
            by: "ana@example.org".into(),
            at_ms: 5,
            document,
            deleted: document.map(|_| (6, "bo@example.org".to_owned())),
        };
        let document = Document { version: 2, file: [3; 16], size: 12 };

        let found = |at_ms, number| FoundDocument {
            room: "r".repeat(MAX_NAME),
            path: vec![(1, "f".repeat(MAX_FILE_NAME)); MAX_DEPTH],
            entry: Entry { at_ms, by: "b".repeat(MAX_AUTHOR), ..entry(number, &"n".repeat(MAX_FILE_NAME), Some(document)) },
        };
        let largest: Vec<FoundDocument> = (0..50).map(|n| found(100 - u64::from(n / 2), n)).collect();
        let bytes = encode_found(8, true, &largest).unwrap();
        assert!(bytes.len() < crate::frame::MAX_FRAME);
        assert_eq!(decode_found(&bytes), Ok((8, true, largest.clone())));
        assert!((0..bytes.len()).step_by(97).all(|end| decode_found(&bytes[..end]).is_err()));
        assert!(decode_found(&[bytes, vec![0]].concat()).is_err());
        assert!(encode_found(8, true, &[largest, vec![found(1, 1)]].concat()).is_err(), "too many");
        assert!(encode_found(8, true, &[found(1, 1), found(2, 2)]).is_err(), "out of order");
        let folder = FoundDocument { entry: entry(1, "Plans", None), ..found(1, 1) };
        assert!(encode_found(8, true, &[folder]).is_err(), "a folder");
        let entries = vec![entry(4, "beams", None), entry(2, "Walls", None), entry(1, "a.txt", Some(document))];
        let page = Page { path: vec![(3, "Plans".into())], entries, more: true };
        let bytes = encode_page(8, &page).unwrap();
        assert_eq!(decode_page(&bytes), Ok((8, page.clone())));
        assert!((0..bytes.len()).all(|end| decode_page(&bytes[..end]).is_err()));
        assert!(decode_page(&[bytes, vec![0]].concat()).is_err());
        let turned = Page { entries: page.entries.iter().rev().cloned().collect(), ..page };
        assert_eq!(encode_page(8, &turned), Err(CodecError::FieldLength));

        let long = |at: usize| Entry { by: "b".repeat(MAX_AUTHOR), ..entry(1, &format!("{at:0>MAX_FILE_NAME$}"), Some(document)) };
        let path = vec![(1, "n".repeat(MAX_FILE_NAME)); MAX_DEPTH];
        let most = Page { path, entries: (0..MAX_PAGE).map(long).collect(), more: true };
        assert!(encode_page(8, &most).unwrap().len() <= crate::frame::MAX_FRAME);

        let version = |number| Version { number, file: [3; 16], size: 12, by: "ana@example.org".into(), at_ms: 5 };
        let versions = vec![version(4), version(3)];
        let bytes = encode_versions(8, &versions).unwrap();
        assert_eq!(decode_versions(&bytes), Ok((8, versions)));
        assert!((0..bytes.len()).all(|end| decode_versions(&bytes[..end]).is_err()));
        assert!(encode_versions(8, &[version(3), version(4)]).is_err() && encode_versions(8, &[]).is_err());
    }
}
