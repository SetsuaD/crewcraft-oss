//! Links to one document of a room's library, for people who are not in the room (task T544, REQUIREMENTS 2.14).
//!
//! Owns: the asks' fields, the links and shared frames and their limits. They go as `request::Request::Library` with
//! `library::Ask::Share`, announced by `more::LIBRARIES`. The text of a link is `crewcraft_enroll::share_link`; who may do
//! what is the server's `library::shares`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `share` is the 16 bytes that a link names):
//! - request `request::SHARE_DOCUMENT`, tag 109: `u8 kind` and: 1 make `str room | u32 entry | u8 may_save | u8 days`,
//!   answered `Ok { cursor: 0 }` and an id frame (133) with the share; 2 list `str room | u32 entry`, answered `Ok { cursor: n }`
//!   and a links frame; 3 end `str room | share`; 4 open `share`, answered `Ok { cursor: 0 }` and a shared frame; 5 save `share
//!   | u16 seen | 16 file`, answered `Ok { cursor }` with the number of the new version. `file` and `seen` are as for
//!   `library::Change::NewVersion`, but the file may be the person's own upload to any room.
//! - links frame: `u8 tag (181) | u32 id | u8 n | n × (share | str by | u64 made_ms | u64 until_ms | u8 may_save | u8 k | k ×
//!   (str person | u64 at_ms))`: the newest first, with who opened it and when they first did.
//! - shared frame: `u8 tag (182) | u32 id | str name | u16 version | 16 file | u64 size | str by | u64 at_ms | str shared_by |
//!   u64 until_ms | u8 may_save`: its newest version, whose file whoever opened the link may download.

use crate::library::Document;
use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_FILE_NAME, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a links frame.
pub const LINKS_TAG: u8 = 181;
/// The first byte of a shared frame.
pub const SHARED_TAG: u8 = 182;
/// The most days a link works.
pub const MAX_DAYS: u8 = 90;
/// The most links a document has at a time.
pub const MAX_LINKS: usize = 10;
/// The most people who can open one link.
pub const MAX_OPENED: usize = 250;

/// What names a share in its link.
pub type ShareId = [u8; 16];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// A link to a document, which works for `days`, 1 to `MAX_DAYS`.
    Make {
        room: String,
        entry: u32,
        /// Whether who opens it may save new versions too.
        may_save: bool,
        days: u8,
    },
    /// The links to a document.
    List {
        room: String,
        entry: u32,
    },
    End {
        room: String,
        share: ShareId,
    },
    Open {
        share: ShareId,
    },
    Save {
        share: ShareId,
        seen: u16,
        file: [u8; 16],
    },
}

/// One link to a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub share: ShareId,
    pub by: String,
    pub made_ms: u64,
    pub until_ms: u64,
    pub may_save: bool,
    /// Who opened it, and when they first did.
    pub opened: Vec<(String, u64)>,
}

/// The document a link leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    pub name: String,
    pub document: Document,
    /// Who saved its last version, and when.
    pub by: String,
    pub at_ms: u64,
    pub shared_by: String,
    pub until_ms: u64,
    pub may_save: bool,
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &Ask) -> Result<(), CodecError> {
    match ask {
        Ask::Make { room, entry, may_save, days } => {
            out.push(1);
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&entry.to_be_bytes());
            out.extend_from_slice(&[u8::from(*may_save), checked_days(*days)?]);
        }
        Ask::List { room, entry } => {
            out.push(2);
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(&entry.to_be_bytes());
        }
        Ask::End { room, share } => {
            out.push(3);
            write_str(out, room, 1, MAX_NAME)?;
            out.extend_from_slice(share);
        }
        Ask::Open { share } => {
            out.push(4);
            out.extend_from_slice(share);
        }
        Ask::Save { share, seen, file } => {
            out.push(5);
            out.extend_from_slice(share);
            out.extend_from_slice(&seen.to_be_bytes());
            out.extend_from_slice(file);
        }
    }
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<Ask, CodecError> {
    let [kind] = read_array(bytes, pos)?;
    Ok(match kind {
        1 => {
            let (room, entry, may_save) = (read_string(bytes, pos, 1, MAX_NAME)?, read_u32(bytes, pos)?, read_bool(bytes, pos)?);
            let [days] = read_array(bytes, pos)?;
            Ask::Make { room, entry, may_save, days: checked_days(days)? }
        }
        2 => Ask::List { room: read_string(bytes, pos, 1, MAX_NAME)?, entry: read_u32(bytes, pos)? },
        3 => Ask::End { room: read_string(bytes, pos, 1, MAX_NAME)?, share: read_array(bytes, pos)? },
        4 => Ask::Open { share: read_array(bytes, pos)? },
        5 => Ask::Save { share: read_array(bytes, pos)?, seen: u16::from_be_bytes(read_array(bytes, pos)?), file: read_array(bytes, pos)? },
        other => return Err(CodecError::BadKind(other)),
    })
}

fn checked_days(days: u8) -> Result<u8, CodecError> {
    if (1..=MAX_DAYS).contains(&days) { Ok(days) } else { Err(CodecError::FieldLength) }
}

/// The links frame answering request `id`. `FieldLength` for more than `MAX_LINKS`, or more than `MAX_OPENED` people.
pub fn encode_links(id: u32, links: &[Link]) -> Result<Vec<u8>, CodecError> {
    check_links(links)?;
    let mut out = vec![LINKS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::try_from(links.len()).map_err(|_| CodecError::FieldLength)?);
    for link in links {
        out.extend_from_slice(&link.share);
        write_str(&mut out, &link.by, 1, MAX_AUTHOR)?;
        out.extend_from_slice(&link.made_ms.to_be_bytes());
        out.extend_from_slice(&link.until_ms.to_be_bytes());
        out.push(u8::from(link.may_save));
        out.push(u8::try_from(link.opened.len()).map_err(|_| CodecError::FieldLength)?);
        for (person, at_ms) in &link.opened {
            write_str(&mut out, person, 1, MAX_AUTHOR)?;
            out.extend_from_slice(&at_ms.to_be_bytes());
        }
    }
    Ok(out)
}

/// Decode exactly one links frame: its request id and the links.
pub fn decode_links(bytes: &[u8]) -> Result<(u32, Vec<Link>), CodecError> {
    let pos = &mut 0;
    let [tag] = read_array(bytes, pos)?;
    if tag != LINKS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, pos)?;
    let [count] = read_array(bytes, pos)?;
    let mut links = Vec::new();
    for _ in 0..count {
        let mut link = Link {
            share: read_array(bytes, pos)?,
            by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
            made_ms: read_u64(bytes, pos)?,
            until_ms: read_u64(bytes, pos)?,
            may_save: read_bool(bytes, pos)?,
            opened: Vec::new(),
        };
        let [people] = read_array(bytes, pos)?;
        for _ in 0..people {
            link.opened.push((read_string(bytes, pos, 1, MAX_AUTHOR)?, read_u64(bytes, pos)?));
        }
        links.push(link);
    }
    if *pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_links(&links)?;
    Ok((id, links))
}

fn check_links(links: &[Link]) -> Result<(), CodecError> {
    let fits = links.len() <= MAX_LINKS && links.iter().all(|link| link.opened.len() <= MAX_OPENED);
    if fits { Ok(()) } else { Err(CodecError::FieldLength) }
}

/// The shared frame answering request `id`.
pub fn encode_shared(id: u32, shared: &Shared) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![SHARED_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_str(&mut out, &shared.name, 1, MAX_FILE_NAME)?;
    out.extend_from_slice(&shared.document.version.to_be_bytes());
    out.extend_from_slice(&shared.document.file);
    out.extend_from_slice(&shared.document.size.to_be_bytes());
    write_str(&mut out, &shared.by, 1, MAX_AUTHOR)?;
    out.extend_from_slice(&shared.at_ms.to_be_bytes());
    write_str(&mut out, &shared.shared_by, 1, MAX_AUTHOR)?;
    out.extend_from_slice(&shared.until_ms.to_be_bytes());
    out.push(u8::from(shared.may_save));
    Ok(out)
}

/// Decode exactly one shared frame: its request id and the document.
pub fn decode_shared(bytes: &[u8]) -> Result<(u32, Shared), CodecError> {
    let pos = &mut 0;
    let [tag] = read_array(bytes, pos)?;
    if tag != SHARED_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, pos)?;
    let shared = Shared {
        name: read_string(bytes, pos, 1, MAX_FILE_NAME)?,
        document: Document { version: u16::from_be_bytes(read_array(bytes, pos)?), file: read_array(bytes, pos)?, size: read_u64(bytes, pos)? },
        by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
        at_ms: read_u64(bytes, pos)?,
        shared_by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
        until_ms: read_u64(bytes, pos)?,
        may_save: read_bool(bytes, pos)?,
    };
    if *pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, shared))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn the_asks_round_trip_and_refuse_cuts_extra_bytes_and_other_terms() {
        let room = || "r".repeat(MAX_NAME);
        let make = |days| Ask::Make { room: room(), entry: 9, may_save: true, days };
        let asks = [
            make(1),
            make(MAX_DAYS),
            Ask::List { room: room(), entry: 9 },
            Ask::End { room: room(), share: [7; 16] },
            Ask::Open { share: [7; 16] },
            Ask::Save { share: [7; 16], seen: 3, file: [8; 16] },
        ];
        for ask in asks {
            let request = Request::Library(crate::library::Ask::Share(ask));
            let bytes = encode_request(3, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((3, request)));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert!(decode_request(&[bytes.as_slice(), &[0]].concat()).is_err());
        }
        let mut bytes = encode_request(3, &Request::Library(crate::library::Ask::Share(make(1)))).unwrap();
        for days in [0, MAX_DAYS + 1] {
            *bytes.last_mut().unwrap() = days;
            assert!(decode_request(&bytes).is_err());
            assert!(encode_request(3, &Request::Library(crate::library::Ask::Share(make(days)))).is_err());
        }
    }

    #[test]
    fn the_frames_round_trip_and_the_largest_one_fits() {
        let link = |share: u8, people| Link {
            share: [share; 16],
            by: "b".repeat(MAX_AUTHOR),
            made_ms: 5,
            until_ms: 9,
            may_save: share == 1,
            opened: vec![("o".repeat(MAX_AUTHOR), 7); people],
        };
        let largest = vec![link(1, MAX_OPENED); MAX_LINKS];
        let bytes = encode_links(8, &largest).unwrap();
        assert!(bytes.len() <= crate::frame::MAX_FRAME);
        assert_eq!(decode_links(&bytes), Ok((8, largest.clone())));
        assert!((0..bytes.len()).step_by(997).all(|end| decode_links(&bytes[..end]).is_err()));
        assert!(decode_links(&[bytes, vec![0]].concat()).is_err());
        assert!(encode_links(8, &vec![link(1, 0); MAX_LINKS + 1]).is_err() && encode_links(8, &[link(1, MAX_OPENED + 1)]).is_err());

        let shared = Shared {
            name: "Plan.pdf".into(),
            document: Document { version: 4, file: [3; 16], size: 12 },
            by: "ana@example.org".into(),
            at_ms: 5,
            shared_by: "bo@example.org".into(),
            until_ms: 9,
            may_save: true,
        };
        let bytes = encode_shared(8, &shared).unwrap();
        assert_eq!(decode_shared(&bytes), Ok((8, shared)));
        assert!((0..bytes.len()).all(|end| decode_shared(&bytes[..end]).is_err()));
        assert!(decode_shared(&[bytes, vec![0]].concat()).is_err());
    }
}
