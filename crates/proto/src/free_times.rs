//! When the people of a room are taken, to find a time for a meeting (docs/MEETINGS.md, task T571), announced by
//! `more::FREE_TIMES`. Nobody is told what takes somebody: only when, and whether it is certain.
//!
//! Owns: `TimesAsk`, `Taken`, `Person`, `Everybody` and their codec. Used by: `request` (the request), the server's connection
//! and the client (the frame).
//!
//! - request `FreeTimes` (`request::FREE_TIMES`, tag 125): `str room | u64 besides | u64 from_ms | u64 to_ms`, at most
//!   `meeting::MAX_WINDOW_MS` apart; `besides` is a meeting that does not count, as the one that is to be moved; 0: none
//! - its answer is `Ok { cursor: n }`, then the free times frame: `u8 196 | u32 id | u8 more | u16 n | n x person`, the asking
//!   person first and then the others by name; `more` 1 says that the room has more people than it lists
//! - a person: `str person | hours | u16 n | n x (u64 from_ms | u64 until_ms | u8 perhaps)`, with `hours` as in `work_hours`

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};
use crate::work_hours::{Hours, read_hours, write_hours};

/// The first byte of a free times frame.
pub const FREE_TIMES_TAG: u8 = 196;
/// The most people one frame lists.
pub const MAX_LOOKED_AT: usize = 1024;
/// The most times one person is taken in a frame.
pub const MAX_TAKEN: usize = 256;
/// The most times that are taken in a frame.
pub const MAX_ALL_TAKEN: usize = 8192;

/// What a `FreeTimes` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimesAsk {
    pub room: String,
    /// A meeting that does not count, as the one that is to be moved; 0: none.
    pub besides: u64,
    pub from_ms: u64,
    pub to_ms: u64,
}

/// A time that is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Taken {
    pub from_ms: u64,
    pub until_ms: u64,
    /// They have not said that they come to what is then.
    pub perhaps: bool,
}

/// Somebody in the room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub person: String,
    /// When they work, if they said so.
    pub hours: Option<Hours>,
    pub taken: Vec<Taken>,
}

/// The answer: the asking person, and then the others in the room.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Everybody {
    pub people: Vec<Person>,
    /// The room has more people.
    pub more: bool,
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &TimesAsk) -> Result<(), CodecError> {
    write_str(out, &ask.room, 1, MAX_NAME)?;
    [ask.besides, ask.from_ms, ask.to_ms].into_iter().for_each(|number| out.extend_from_slice(&number.to_be_bytes()));
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<TimesAsk, CodecError> {
    let room = read_string(bytes, pos, 1, MAX_NAME)?;
    Ok(TimesAsk { room, besides: read_u64(bytes, pos)?, from_ms: read_u64(bytes, pos)?, to_ms: read_u64(bytes, pos)? })
}

/// Encode the free times frame answering request `id`.
pub fn encode_free_times(id: u32, all: &Everybody) -> Result<Vec<u8>, CodecError> {
    if all.people.iter().map(|one| one.taken.len()).sum::<usize>() > MAX_ALL_TAKEN {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![FREE_TIMES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(all.more));
    write_count(&mut out, all.people.len(), MAX_LOOKED_AT)?;
    for one in &all.people {
        write_str(&mut out, &one.person, 1, MAX_AUTHOR)?;
        write_hours(&mut out, one.hours.as_ref())?;
        write_count(&mut out, one.taken.len(), MAX_TAKEN)?;
        for taken in &one.taken {
            out.extend_from_slice(&taken.from_ms.to_be_bytes());
            out.extend_from_slice(&taken.until_ms.to_be_bytes());
            out.push(u8::from(taken.perhaps));
        }
    }
    Ok(out)
}

/// Decode exactly one free times frame, and the id of the request it answers.
pub fn decode_free_times(bytes: &[u8]) -> Result<(u32, Everybody), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != FREE_TIMES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let mut all = Everybody { people: Vec::new(), more: read_bool(bytes, &mut pos)? };
    let mut left = MAX_ALL_TAKEN;
    for _ in 0..read_count(bytes, &mut pos, MAX_LOOKED_AT)? {
        let (person, hours) = (read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_hours(bytes, &mut pos)?);
        let mut taken = Vec::new();
        let count = read_count(bytes, &mut pos, MAX_TAKEN)?;
        left = left.checked_sub(count).ok_or(CodecError::FieldLength)?;
        for _ in 0..count {
            taken.push(Taken { from_ms: read_u64(bytes, &mut pos)?, until_ms: read_u64(bytes, &mut pos)?, perhaps: read_bool(bytes, &mut pos)? });
        }
        all.people.push(Person { person, hours, taken });
    }
    if pos == bytes.len() { Ok((id, all)) } else { Err(CodecError::TrailingBytes) }
}

fn write_count(out: &mut Vec<u8>, count: usize, most: usize) -> Result<(), CodecError> {
    let count = Some(count).filter(|count| *count <= most).and_then(|count| u16::try_from(count).ok()).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

fn read_count(bytes: &[u8], pos: &mut usize, most: usize) -> Result<usize, CodecError> {
    let count = usize::from(u16::from_be_bytes(read_array::<2>(bytes, pos)?));
    if count <= most { Ok(count) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn person(name: &str, taken: usize) -> Person {
        let taken = (0..taken as u64).map(|n| Taken { from_ms: n, until_ms: n + 9, perhaps: n % 2 == 1 }).collect();
        Person { person: name.to_owned(), hours: None, taken }
    }

    #[test]
    fn asking_for_free_times_survives_the_wire_and_is_not_read_when_cut() {
        let ask = Request::FreeTimes(TimesAsk { room: "plans".into(), besides: 7, from_ms: 100, to_ms: 200 });
        let bytes = encode_request(5, &ask).unwrap();
        assert_eq!(decode_request(&bytes), Ok((5, ask)));
        for cut in 0..bytes.len() {
            assert!(decode_request(&bytes[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn a_free_times_frame_survives_the_wire_and_nothing_else_is_one() {
        let hours = Some(Hours { days: 0b1_1111, from: 480, to: 1020, offset: -360 });
        let all = Everybody { people: vec![Person { hours, ..person("ana@example.org", 3) }, person("bo@example.org", 0)], more: true };
        let bytes = encode_free_times(9, &all).unwrap();
        assert_eq!(decode_free_times(&bytes), Ok((9, all)));
        for cut in 0..bytes.len() {
            assert!(decode_free_times(&bytes[..cut]).is_err(), "{cut}");
        }
        assert_eq!(decode_free_times(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert_eq!(decode_free_times(&[1]), Err(CodecError::BadKind(1)));
        let many = |people: usize, taken: usize| {
            encode_free_times(1, &Everybody { people: (0..people).map(|n| person(&format!("p{n}@example.org"), taken)).collect(), more: false })
        };
        for (people, taken) in [(MAX_LOOKED_AT, 8), (32, MAX_TAKEN)] {
            let full = many(people, taken).unwrap();
            assert!(full.len() < crate::frame::MAX_FRAME && decode_free_times(&full).is_ok());
        }
        for (people, taken) in [(MAX_LOOKED_AT + 1, 0), (1, MAX_TAKEN + 1), (33, MAX_TAKEN)] {
            assert_eq!(many(people, taken), Err(CodecError::FieldLength));
        }
        // One time more than all may have, said by a frame that does not come from here.
        let mut full = many(32, MAX_TAKEN).unwrap();
        full[6..8].copy_from_slice(&33_u16.to_be_bytes());
        let extra = many(1, 1).unwrap();
        full.extend_from_slice(&extra[8..]);
        assert_eq!(decode_free_times(&full), Err(CodecError::FieldLength));
    }
}
