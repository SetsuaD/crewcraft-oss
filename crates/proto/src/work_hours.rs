//! When people work (task T559, REQUIREMENTS 2.3): the days and hours a person gives, which others see before they write.
//!
//! Owns: the fields of request `WorkHours`, its answer, and which hours are valid. Announced by `more::WORK_HOURS`. Used by the
//! server's connection and journal, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8; `hours` is `u8 days | u16 from | u16 to | i16 offset`,
//! all 0: none):
//! - request `WorkHours` (`request::WORK_HOURS`, tag 118): `u8 1 | u64 known` reads, where `known` is the cursor of the last
//!   answer, 0 for none; `u8 2 | hours` gives the person's own from now on. Reading is answered `Ok { cursor }`, and when that
//!   is not `known`, by one frame: `u8 tag (188) | u32 id | hours | u16 n | n × (str person | hours)`: the asking person's
//!   own, then those of everybody they share a room with who gave some, by name. Giving them is answered `Ok { cursor: 0 }`.
//!
//! The server has no time zones: the client says how far the person's clock is from UTC, and says so again when that changes.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame.
pub const WORK_HOURS_TAG: u8 = 188;
/// The most people one frame lists.
pub const MAX_LISTED_HOURS: usize = 1024;
const DAY_MINUTES: u16 = 24 * 60;
/// The furthest a clock on Earth is from UTC, in minutes.
const MAX_OFFSET: u16 = 14 * 60;

/// The days on which a person works, and from when until when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hours {
    /// Bit 0 is Monday, bit 6 Sunday.
    pub days: u8,
    /// Minutes after midnight where the person is. An end before the start is on the next day.
    pub from: u16,
    pub to: u16,
    /// How far their clock is ahead of UTC, in minutes.
    pub offset: i16,
}

impl Hours {
    pub fn valid(&self) -> bool {
        (1..1 << 7).contains(&self.days)
            && self.from < DAY_MINUTES
            && self.to < DAY_MINUTES
            && self.from != self.to
            && self.offset.unsigned_abs() <= MAX_OFFSET
    }
}

/// What a `WorkHours` request asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoursAsk {
    Read {
        known: u64,
    },
    /// `None`: the person gives none.
    Give {
        hours: Option<Hours>,
    },
}

/// The person's own hours, and those of the people around them, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllHours {
    pub own: Option<Hours>,
    pub people: Vec<(String, Hours)>,
}

/// Append `hours`, or that there are none; `FieldLength` for hours that are not valid.
pub fn write_hours(out: &mut Vec<u8>, hours: Option<&Hours>) -> Result<(), CodecError> {
    if hours.is_some_and(|hours| !hours.valid()) {
        return Err(CodecError::FieldLength);
    }
    let Hours { days, from, to, offset } = hours.copied().unwrap_or(Hours { days: 0, from: 0, to: 0, offset: 0 });
    out.push(days);
    out.extend_from_slice(&from.to_be_bytes());
    out.extend_from_slice(&to.to_be_bytes());
    out.extend_from_slice(&offset.to_be_bytes());
    Ok(())
}

pub fn read_hours(bytes: &[u8], pos: &mut usize) -> Result<Option<Hours>, CodecError> {
    let [days, a, b, c, d, e, f] = read_array(bytes, pos)?;
    let hours = Hours { days, from: u16::from_be_bytes([a, b]), to: u16::from_be_bytes([c, d]), offset: i16::from_be_bytes([e, f]) };
    match hours {
        Hours { days: 0, from: 0, to: 0, offset: 0 } => Ok(None),
        hours if hours.valid() => Ok(Some(hours)),
        _ => Err(CodecError::FieldLength),
    }
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &HoursAsk) -> Result<(), CodecError> {
    match ask {
        HoursAsk::Read { known } => {
            out.push(1);
            out.extend_from_slice(&known.to_be_bytes());
            Ok(())
        }
        HoursAsk::Give { hours } => {
            out.push(2);
            write_hours(out, hours.as_ref())
        }
    }
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<HoursAsk, CodecError> {
    match read_array(bytes, pos)? {
        [1] => Ok(HoursAsk::Read { known: read_u64(bytes, pos)? }),
        [2] => Ok(HoursAsk::Give { hours: read_hours(bytes, pos)? }),
        [other] => Err(CodecError::BadKind(other)),
    }
}

/// The frame answering `WorkHours` request `id`.
pub fn encode_work_hours(id: u32, all: &AllHours) -> Result<Vec<u8>, CodecError> {
    if all.people.len() > MAX_LISTED_HOURS {
        return Err(CodecError::FieldLength);
    }
    let mut out = vec![WORK_HOURS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    write_hours(&mut out, all.own.as_ref())?;
    out.extend_from_slice(&(all.people.len() as u16).to_be_bytes());
    for (person, hours) in &all.people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
        write_hours(&mut out, Some(hours))?;
    }
    Ok(out)
}

/// Read the frame: the request it answers, and what it says.
pub fn decode_work_hours(bytes: &[u8]) -> Result<(u32, AllHours), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != WORK_HOURS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let own = read_hours(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_LISTED_HOURS {
        return Err(CodecError::FieldLength);
    }
    let person = |_| Ok((read_string(bytes, &mut pos, 1, MAX_AUTHOR)?, read_hours(bytes, &mut pos)?.ok_or(CodecError::FieldLength)?));
    let people = (0..count).map(person).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, AllHours { own, people }))
}

/// The cursor that answers a read with `all`: the same for the same, and never 0.
pub fn cursor(all: &AllHours) -> Result<u64, CodecError> {
    Ok(crate::presence::digest(&encode_work_hours(0, all)?))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const DAY: Hours = Hours { days: 0b1_1111, from: 8 * 60, to: 17 * 60, offset: -360 };

    #[test]
    fn the_frame_reads_back_and_its_cursor_follows_every_change() {
        let night = Hours { days: 1 << 6, from: 22 * 60, to: 6 * 60, offset: 345 };
        let all = AllHours { own: Some(DAY), people: vec![("bo@example.org".into(), night), ("cy@example.org".into(), DAY)] };
        for all in [all.clone(), AllHours { own: None, ..all.clone() }, AllHours::default()] {
            let frame = encode_work_hours(9, &all).unwrap();
            assert_eq!(decode_work_hours(&frame), Ok((9, all)));
            for end in 0..frame.len() {
                assert!(decode_work_hours(&frame[..end]).is_err());
            }
            assert!(decode_work_hours(&[frame, vec![0]].concat()).is_err());
        }
        let mut other = all.clone();
        other.people[0].1.offset += 60;
        assert_ne!(cursor(&all), cursor(&other));
    }

    #[test]
    fn hours_nobody_can_have_are_refused() {
        for bad in [
            Hours { days: 0, ..DAY },
            Hours { days: 1 << 7, ..DAY },
            Hours { from: 1440, ..DAY },
            Hours { to: 1440, ..DAY },
            Hours { to: DAY.from, ..DAY },
            Hours { offset: 841, ..DAY },
            Hours { offset: i16::MIN, ..DAY },
        ] {
            assert!(!bad.valid() && write_hours(&mut Vec::new(), Some(&bad)).is_err(), "{bad:?}");
            let raw = [&[bad.days][..], &bad.from.to_be_bytes(), &bad.to.to_be_bytes(), &bad.offset.to_be_bytes()].concat();
            assert!(read_hours(&raw, &mut 0).is_err(), "{bad:?}");
        }
    }
}
