//! The directory (task T560, REQUIREMENTS 2.12 and 2.17): the people of a server with the name, title and other details each
//! has, found by any of them, and the card of one person with who they report to and who reports to them.
//!
//! Owns: `Details`, the fields of request `Directory` and its answers. Announced by `more::DIRECTORY`. Used by the server's
//! connection and journal, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `details` is one `str` for each `Field` in order, empty
//! when not given; `entry` is `str address | details`):
//! - request `Directory` (`request::DIRECTORY`, tag 119): `u8 1 | str query` finds people, `u8 2 | str address` reads the card
//!   of one, the person's own when it is empty, and `u8 3 | details` gives the person's own details from now on.
//! - Finding and reading are answered `Ok { cursor: 0 }` and one frame: `u8 tag (189) | u32 id`, then `u8 1 | u8 more |
//!   u16 n | n × entry` for people found, or `u8 2 | entry | u8 fixed | u8 has manager [| entry] | u8 more | u16 n |
//!   n × entry` for a card. Giving details is answered `Ok { cursor: 0 }` alone.
//!
//! `fixed` has a bit for each field of the person's own card that the server's administrator gave: what the person gives for
//! it is ignored.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, MAX_QUERY, read_array, read_bool, read_string, read_u32, write_str};

/// The first byte of the frame.
pub const DIRECTORY_TAG: u8 = 189;
/// The most people one frame lists.
pub const MAX_ENTRIES: usize = 50;
/// The most characters in a detail that is not an address.
pub const MAX_DETAIL_CHARS: usize = 100;

/// What a card says of a person besides their address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Title,
    Department,
    /// The address of the person they report to.
    Manager,
    Phone,
    Location,
}

impl Field {
    pub const ALL: [Field; 6] = [Field::Name, Field::Title, Field::Department, Field::Manager, Field::Phone, Field::Location];

    /// Its name in a command.
    pub fn word(self) -> &'static str {
        match self {
            Field::Name => "name",
            Field::Title => "title",
            Field::Department => "department",
            Field::Manager => "manager",
            Field::Phone => "phone",
            Field::Location => "location",
        }
    }

    pub fn from_word(word: &str) -> Option<Field> {
        Self::ALL.into_iter().find(|field| field.word().eq_ignore_ascii_case(word))
    }

    fn most_bytes(self) -> usize {
        if self == Field::Manager { MAX_AUTHOR } else { MAX_DETAIL_CHARS * 4 }
    }
}

/// The details of a person; empty when not given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details([String; Field::ALL.len()]);

impl Details {
    pub fn get(&self, field: Field) -> &str {
        &self.0[field as usize]
    }

    pub fn set(&mut self, field: Field, text: impl Into<String>) {
        self.0[field as usize] = text.into();
    }
}

/// A person in the directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub address: String,
    pub details: Details,
}

impl Entry {
    /// Their name, or their address when they have none.
    pub fn called(&self) -> &str {
        let name = self.details.get(Field::Name);
        if name.is_empty() { &self.address } else { name }
    }
}

/// What a `Directory` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryAsk {
    Find {
        query: String,
    },
    /// Empty: the person's own.
    Card {
        address: String,
    },
    Give {
        details: Details,
    },
}

/// One person, and those next to them in the organization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Card {
    pub person: Entry,
    /// A bit for each field the administrator gave, on the person's own card.
    pub fixed: u8,
    pub manager: Option<Entry>,
    /// Those who report to them.
    pub reports: Vec<Entry>,
    /// More do.
    pub more: bool,
}

impl Card {
    pub fn is_fixed(&self, field: Field) -> bool {
        self.fixed & 1 << field as u8 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectoryAnswer {
    Found {
        people: Vec<Entry>,
        /// Others match too.
        more: bool,
    },
    Card(Box<Card>),
}

/// Append `details`; `FieldLength` when one is longer than it can be.
pub fn write_details(out: &mut Vec<u8>, details: &Details) -> Result<(), CodecError> {
    Field::ALL.into_iter().try_for_each(|field| write_str(out, details.get(field), 0, field.most_bytes()))
}

pub fn read_details(bytes: &[u8], pos: &mut usize) -> Result<Details, CodecError> {
    let mut details = Details::default();
    for field in Field::ALL {
        details.set(field, read_string(bytes, pos, 0, field.most_bytes())?);
    }
    Ok(details)
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &DirectoryAsk) -> Result<(), CodecError> {
    match ask {
        DirectoryAsk::Find { query } => {
            out.push(1);
            write_str(out, query, 0, MAX_QUERY)
        }
        DirectoryAsk::Card { address } => {
            out.push(2);
            write_str(out, address, 0, MAX_AUTHOR)
        }
        DirectoryAsk::Give { details } => {
            out.push(3);
            write_details(out, details)
        }
    }
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<DirectoryAsk, CodecError> {
    match read_array(bytes, pos)? {
        [1] => Ok(DirectoryAsk::Find { query: read_string(bytes, pos, 0, MAX_QUERY)? }),
        [2] => Ok(DirectoryAsk::Card { address: read_string(bytes, pos, 0, MAX_AUTHOR)? }),
        [3] => Ok(DirectoryAsk::Give { details: read_details(bytes, pos)? }),
        [other] => Err(CodecError::BadKind(other)),
    }
}

fn write_entry(out: &mut Vec<u8>, entry: &Entry) -> Result<(), CodecError> {
    write_str(out, &entry.address, 1, MAX_AUTHOR)?;
    write_details(out, &entry.details)
}

fn read_entry(bytes: &[u8], pos: &mut usize) -> Result<Entry, CodecError> {
    Ok(Entry { address: read_string(bytes, pos, 1, MAX_AUTHOR)?, details: read_details(bytes, pos)? })
}

fn write_entries(out: &mut Vec<u8>, entries: &[Entry], more: bool) -> Result<(), CodecError> {
    if entries.len() > MAX_ENTRIES {
        return Err(CodecError::FieldLength);
    }
    out.push(u8::from(more));
    out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
    entries.iter().try_for_each(|entry| write_entry(out, entry))
}

fn read_entries(bytes: &[u8], pos: &mut usize) -> Result<(Vec<Entry>, bool), CodecError> {
    let more = read_bool(bytes, pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, pos)?));
    if count > MAX_ENTRIES {
        return Err(CodecError::FieldLength);
    }
    let entries = (0..count).map(|_| read_entry(bytes, pos)).collect::<Result<_, _>>()?;
    Ok((entries, more))
}

/// The frame answering `Directory` request `id`.
pub fn encode_directory(id: u32, answer: &DirectoryAnswer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![DIRECTORY_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    match answer {
        DirectoryAnswer::Found { people, more } => {
            out.push(1);
            write_entries(&mut out, people, *more)?;
        }
        DirectoryAnswer::Card(card) => {
            let Card { person, fixed, manager, reports, more } = &**card;
            out.push(2);
            write_entry(&mut out, person)?;
            out.extend([*fixed, u8::from(manager.is_some())]);
            manager.iter().try_for_each(|manager| write_entry(&mut out, manager))?;
            write_entries(&mut out, reports, *more)?;
        }
    }
    Ok(out)
}

/// Read the frame: the request it answers, and what it says.
pub fn decode_directory(bytes: &[u8]) -> Result<(u32, DirectoryAnswer), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != DIRECTORY_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let answer = match read_array(bytes, &mut pos)? {
        [1] => {
            let (people, more) = read_entries(bytes, &mut pos)?;
            DirectoryAnswer::Found { people, more }
        }
        [2] => {
            let person = read_entry(bytes, &mut pos)?;
            let [fixed] = read_array(bytes, &mut pos)?;
            let manager = if read_bool(bytes, &mut pos)? { Some(read_entry(bytes, &mut pos)?) } else { None };
            let (reports, more) = read_entries(bytes, &mut pos)?;
            DirectoryAnswer::Card(Box::new(Card { person, fixed, manager, reports, more }))
        }
        [other] => return Err(CodecError::BadKind(other)),
    };
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, answer))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn entry(address: &str, name: &str) -> Entry {
        let mut entry = Entry { address: address.into(), details: Details::default() };
        entry.details.set(Field::Name, name);
        entry.details.set(Field::Location, "Duluth");
        entry
    }

    #[test]
    fn both_answers_read_back_and_nothing_shorter_or_longer_does() {
        let (ana, bo) = (entry("ana@example.org", "Ana Ray"), entry("bo@example.org", ""));
        let card = Card { person: ana.clone(), fixed: 0b101, manager: Some(bo.clone()), reports: vec![bo.clone(), ana.clone()], more: true };
        for answer in [
            DirectoryAnswer::Found { people: vec![ana, bo], more: true },
            DirectoryAnswer::Found { people: Vec::new(), more: false },
            DirectoryAnswer::Card(Box::new(Card { manager: None, reports: Vec::new(), ..card.clone() })),
            DirectoryAnswer::Card(Box::new(card)),
        ] {
            let frame = encode_directory(9, &answer).unwrap();
            assert_eq!(decode_directory(&frame), Ok((9, answer)));
            for end in 0..frame.len() {
                assert!(decode_directory(&frame[..end]).is_err());
            }
            assert!(decode_directory(&[frame, vec![0]].concat()).is_err());
        }
    }

    #[test]
    fn a_detail_as_long_as_one_can_be_is_written_and_a_longer_one_refused() {
        for (field, most) in [(Field::Title, MAX_DETAIL_CHARS * 4), (Field::Manager, MAX_AUTHOR)] {
            for (length, fits) in [(most, true), (most + 1, false)] {
                let mut details = Details::default();
                details.set(field, "x".repeat(length));
                assert_eq!(write_details(&mut Vec::new(), &details).is_ok(), fits, "{field:?} {length}");
            }
        }
    }
}
