//! A person's own sections of their room list (task T447): headings they made, in their order, and the rooms they put
//! under each. Kept by the server, so that every device of theirs lists the same.
//!
//! Owns: the two requests' fields, the sections frame and what makes a list of sections valid. Announced by
//! `more::SECTIONS`. Used by the server's connection and journal, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - `sections`: `u8 n | n × (str name | u16 k | k × str room)`, in the person's order. `check` says what is valid.
//! - request `SetSections` (`request::SET_SECTIONS`, tag 73): `u64 base | sections`: these are the person's sections from
//!   now on, if `base` is still the revision of what the server has; `E_CONFLICT` if it is not, because another device
//!   changed them. Rooms the person is not in are left out. Answered `Ok { cursor }` with the new revision, or the one
//!   there was when nothing changed.
//! - request `ListSections` (`request::LIST_SECTIONS`, tag 74): `u64 known`, the revision the client has, 0 for none.
//!   Answered `Ok { cursor }` with the server's, and when that is another one, by one sections frame: `u8 tag (156) |
//!   u32 id | u64 revision | sections`.
//!
//! The revision is the server's own number for one person's sections: 0 until they make the first, and higher with every
//! change.

use std::collections::BTreeSet;

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_ROOMS, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a sections frame.
pub const SECTIONS_TAG: u8 = 156;
/// The most sections one person has.
pub const MAX_SECTIONS: usize = 50;
/// The longest name of a section, in bytes.
pub const MAX_SECTION_NAME: usize = 64;

/// One section: its name and its rooms, in the person's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub rooms: Vec<String>,
}

/// Whether `name` can name a section: 1 to `MAX_SECTION_NAME` bytes, no control character, no space around it.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_SECTION_NAME && name.trim() == name && !name.chars().any(char::is_control)
}

/// Whether two names are the same to a person.
pub fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `FieldLength` for more than `MAX_SECTIONS` sections or `MAX_ROOMS` rooms in them, a name that is not valid or a room
/// outside 1 to `MAX_NAME` bytes; `BadKind(SECTIONS_TAG)` for two sections with one name or a room that is listed twice.
pub fn check(sections: &[Section]) -> Result<(), CodecError> {
    let (mut names, mut rooms) = (BTreeSet::new(), BTreeSet::new());
    if sections.len() > MAX_SECTIONS || sections.iter().map(|section| section.rooms.len()).sum::<usize>() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    for section in sections {
        if !valid_name(&section.name) || section.rooms.iter().any(|room| room.is_empty() || room.len() > MAX_NAME) {
            return Err(CodecError::FieldLength);
        }
        if !names.insert(section.name.to_lowercase()) || !section.rooms.iter().all(|room| rooms.insert(room)) {
            return Err(CodecError::BadKind(SECTIONS_TAG));
        }
    }
    Ok(())
}

/// Append valid `sections` to `out`; the errors of `check`.
pub fn write(out: &mut Vec<u8>, sections: &[Section]) -> Result<(), CodecError> {
    check(sections)?;
    out.push(sections.len() as u8);
    for section in sections {
        write_str(out, &section.name, 1, MAX_SECTION_NAME)?;
        out.extend_from_slice(&(section.rooms.len() as u16).to_be_bytes());
        for room in &section.rooms {
            write_str(out, room, 1, MAX_NAME)?;
        }
    }
    Ok(())
}

/// Read valid sections at `pos`.
pub fn read(bytes: &[u8], pos: &mut usize) -> Result<Vec<Section>, CodecError> {
    let [count] = read_array::<1>(bytes, pos)?;
    if usize::from(count) > MAX_SECTIONS {
        return Err(CodecError::FieldLength);
    }
    let mut sections = Vec::with_capacity(count.into());
    for _ in 0..count {
        let name = read_string(bytes, pos, 1, MAX_SECTION_NAME)?;
        let rooms = usize::from(u16::from_be_bytes(read_array::<2>(bytes, pos)?));
        if rooms > MAX_ROOMS {
            return Err(CodecError::FieldLength);
        }
        let rooms = (0..rooms).map(|_| read_string(bytes, pos, 1, MAX_NAME)).collect::<Result<_, _>>()?;
        sections.push(Section { name, rooms });
    }
    check(&sections)?;
    Ok(sections)
}

/// The sections frame answering `ListSections` request `id`.
pub fn encode_sections(id: u32, revision: u64, sections: &[Section]) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![SECTIONS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&revision.to_be_bytes());
    write(&mut out, sections)?;
    Ok(out)
}

/// Read exactly one sections frame: its request id, the revision and the sections.
pub fn decode_sections(bytes: &[u8]) -> Result<(u32, u64, Vec<Section>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != SECTIONS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let revision = read_u64(bytes, &mut pos)?;
    let sections = read(bytes, &mut pos)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, revision, sections))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn section(name: &str, rooms: &[&str]) -> Section {
        Section { name: name.to_owned(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() }
    }

    #[test]
    fn the_requests_and_the_frame_round_trip_and_refuse_cuts_and_extra_bytes() -> Result<(), CodecError> {
        let sections = vec![section("Kunden", &["plans", "site"]), section("Später", &[])];
        let requests = [Request::SetSections { base: 7, sections: sections.clone() }, Request::ListSections { known: 9 }];
        for request in requests {
            let bytes = encode_request(3, &request)?;
            assert_eq!(decode_request(&bytes)?, (3, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert_eq!(decode_request(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        }
        let bytes = encode_sections(4, 8, &sections)?;
        assert_eq!(decode_sections(&bytes)?, (4, 8, sections));
        assert!((0..bytes.len()).all(|end| decode_sections(&bytes[..end]).is_err()));
        assert_eq!(decode_sections(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn a_name_or_a_room_twice_and_names_and_counts_out_of_range_are_refused() {
        let twice = Err(CodecError::BadKind(SECTIONS_TAG));
        assert_eq!(check(&[section("Clients", &[]), section("clients", &[])]), twice);
        assert_eq!(check(&[section("A", &["plans"]), section("B", &["plans"])]), twice);
        for name in ["", " A", "A ", "a\nb", &"x".repeat(MAX_SECTION_NAME + 1)] {
            assert_eq!(check(&[section(name, &[])]), Err(CodecError::FieldLength), "{name:?}");
        }
        assert_eq!(check(&[section("A", &[""])]), Err(CodecError::FieldLength));
        let many = |count: usize| (0..count).map(|at| section(&format!("s{at}"), &[])).collect::<Vec<_>>();
        assert_eq!(check(&many(MAX_SECTIONS)), Ok(()));
        assert_eq!(check(&many(MAX_SECTIONS + 1)), Err(CodecError::FieldLength));
        let rooms = |count: usize| vec![Section { name: "A".to_owned(), rooms: (0..count).map(|at| format!("r{at}")).collect() }];
        assert_eq!(check(&rooms(MAX_ROOMS)), Ok(()));
        assert_eq!(check(&rooms(MAX_ROOMS + 1)), Err(CodecError::FieldLength));
    }

    #[test]
    fn the_most_there_can_be_fits_a_frame() -> Result<(), CodecError> {
        let mut sections: Vec<_> = (0..MAX_SECTIONS).map(|at| section(&format!("{at:0>width$}", width = MAX_SECTION_NAME), &[])).collect();
        sections[0].rooms = (0..MAX_ROOMS).map(|at| format!("{at:0>MAX_NAME$}")).collect();
        assert!(encode_sections(1, u64::MAX, &sections)?.len() < crate::frame::MAX_FRAME);
        Ok(())
    }
}
