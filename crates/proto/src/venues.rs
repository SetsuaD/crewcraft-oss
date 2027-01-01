//! Places to meet that a server lists, such as its meeting rooms, and which meetings have one (docs/MEETINGS.md, task T648).
//! A place has one meeting at a time. The code calls them venues, because a place is many things.
//!
//! Owns: the fields of request `Venues`, its frame, what a name may be, and the limits. Announced by `more::VENUES`. Used by
//! the server's connection and by the client's session.
//!
//! - request `Venues` (`request::VENUES`, tag 135): `u8 what`, then
//!   - 1 list them; 2 add one: `str name | u16 seats`, 0 when nobody said how many; 3 change one: `u32 venue | str name | u16 seats`;
//!     4 take one away: `u32 venue`
//!   - 5 book one for meetings of one room: `u32 venue | u16 n | n x u64 meeting`; those at whose time it is taken stay as they are.
//!     Venue 0 gives back what they have
//!   - 6 which the meetings of a time have: `u64 from_ms | u64 to_ms`, as in `MeetingList`
//!   - 7 which are free for meetings, 8 which ones meetings have: `u16 n | n x u64 meeting`
//! - its answer is `Ok { cursor: n }`, then the frame `u8 202 | u32 id | u8 what`, then
//!   - 1, after the first four: `u8 may_change | u16 n | n x (u32 venue | str name | u16 seats | u32 meetings to come)`, by name
//!   - 2, after 5, 6 and 8: `u16 n | n x (u64 meeting | u32 venue)`: of the meetings asked about, those that have one
//!   - 3, after 7: `u16 n | n x (u32 venue | u16 free)`, for how many of them each is free, or theirs

use crate::message::CodecError;
use crate::request::{read_array, read_bool, read_string, read_u32, read_u64, write_str};
use crate::series::MAX_OCCURRENCES;

/// The first byte of the frame.
pub const VENUES_TAG: u8 = 202;
/// The most a server has.
pub const MAX_VENUES: usize = 200;
/// The most bytes of a name.
pub const MAX_VENUE_NAME: usize = 64;

/// What a `Venues` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VenueAsk {
    List,
    Add {
        name: String,
        seats: u16,
    },
    Change {
        venue: u32,
        name: String,
        seats: u16,
    },
    Remove {
        venue: u32,
    },
    /// The meetings have this one from now on; `None`: none.
    Book {
        venue: Option<u32>,
        meetings: Vec<u64>,
    },
    Between {
        from_ms: u64,
        to_ms: u64,
    },
    Free {
        meetings: Vec<u64>,
    },
    /// Which ones they have.
    Of {
        meetings: Vec<u64>,
    },
}

/// A place to meet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Venue {
    pub id: u32,
    pub name: String,
    /// 0 when nobody said.
    pub seats: u16,
    /// How many meetings that are not over have it.
    pub booked: u32,
}

/// The answer to a `Venues` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VenueAnswer {
    All {
        venues: Vec<Venue>,
        may_change: bool,
    },
    /// Each meeting that has one, and which.
    Booked(Vec<(u64, u32)>),
    /// For how many of the meetings each is free.
    Free(Vec<(u32, u16)>),
}

/// The name for a place that somebody wrote as `text`: `None` when it cannot be one.
pub fn name_of(text: &str) -> Option<&str> {
    let name = text.trim();
    (!name.is_empty() && name.len() <= MAX_VENUE_NAME && !name.chars().any(char::is_control)).then_some(name)
}

pub(crate) fn write_ask(out: &mut Vec<u8>, ask: &VenueAsk) -> Result<(), CodecError> {
    match ask {
        VenueAsk::List => out.push(1),
        VenueAsk::Add { name, seats } => {
            out.push(2);
            write_str(out, name, 1, MAX_VENUE_NAME)?;
            out.extend_from_slice(&seats.to_be_bytes());
        }
        VenueAsk::Change { venue, name, seats } => {
            out.push(3);
            out.extend_from_slice(&venue.to_be_bytes());
            write_str(out, name, 1, MAX_VENUE_NAME)?;
            out.extend_from_slice(&seats.to_be_bytes());
        }
        VenueAsk::Remove { venue } => {
            out.push(4);
            out.extend_from_slice(&venue.to_be_bytes());
        }
        VenueAsk::Book { venue, meetings } => {
            out.push(5);
            out.extend_from_slice(&venue.unwrap_or_default().to_be_bytes());
            write_meetings(out, meetings)?;
        }
        VenueAsk::Between { from_ms, to_ms } => {
            out.push(6);
            [from_ms, to_ms].into_iter().for_each(|at_ms| out.extend_from_slice(&at_ms.to_be_bytes()));
        }
        VenueAsk::Free { meetings } => {
            out.push(7);
            write_meetings(out, meetings)?;
        }
        VenueAsk::Of { meetings } => {
            out.push(8);
            write_meetings(out, meetings)?;
        }
    }
    Ok(())
}

pub(crate) fn read_ask(bytes: &[u8], pos: &mut usize) -> Result<VenueAsk, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    Ok(match what {
        1 => VenueAsk::List,
        2 => VenueAsk::Add { name: read_string(bytes, pos, 1, MAX_VENUE_NAME)?, seats: read_u16(bytes, pos)? },
        3 => VenueAsk::Change { venue: read_u32(bytes, pos)?, name: read_string(bytes, pos, 1, MAX_VENUE_NAME)?, seats: read_u16(bytes, pos)? },
        4 => VenueAsk::Remove { venue: read_u32(bytes, pos)? },
        5 => VenueAsk::Book { venue: Some(read_u32(bytes, pos)?).filter(|venue| *venue != 0), meetings: read_meetings(bytes, pos)? },
        6 => VenueAsk::Between { from_ms: read_u64(bytes, pos)?, to_ms: read_u64(bytes, pos)? },
        7 => VenueAsk::Free { meetings: read_meetings(bytes, pos)? },
        8 => VenueAsk::Of { meetings: read_meetings(bytes, pos)? },
        other => return Err(CodecError::BadKind(other)),
    })
}

/// The frame answering `Venues` request `id`.
pub fn encode_venues(id: u32, answer: &VenueAnswer) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![VENUES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    match answer {
        VenueAnswer::All { venues, may_change } => {
            out.extend_from_slice(&[1, u8::from(*may_change)]);
            write_count(&mut out, venues.len(), MAX_VENUES)?;
            for one in venues {
                out.extend_from_slice(&one.id.to_be_bytes());
                write_str(&mut out, &one.name, 1, MAX_VENUE_NAME)?;
                out.extend_from_slice(&one.seats.to_be_bytes());
                out.extend_from_slice(&one.booked.to_be_bytes());
            }
        }
        VenueAnswer::Booked(meetings) => {
            out.push(2);
            write_count(&mut out, meetings.len(), MAX_OCCURRENCES)?;
            for (meeting, venue) in meetings {
                out.extend_from_slice(&meeting.to_be_bytes());
                out.extend_from_slice(&venue.to_be_bytes());
            }
        }
        VenueAnswer::Free(venues) => {
            out.push(3);
            write_count(&mut out, venues.len(), MAX_VENUES)?;
            for (venue, free) in venues {
                out.extend_from_slice(&venue.to_be_bytes());
                out.extend_from_slice(&free.to_be_bytes());
            }
        }
    }
    Ok(out)
}

/// Read the frame: the request it answers, and the answer.
pub fn decode_venues(bytes: &[u8]) -> Result<(u32, VenueAnswer), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != VENUES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [what] = read_array::<1>(bytes, &mut pos)?;
    let answer = match what {
        1 => {
            let may_change = read_bool(bytes, &mut pos)?;
            let venue = |pos: &mut usize| {
                let (id, name) = (read_u32(bytes, pos)?, read_string(bytes, pos, 1, MAX_VENUE_NAME)?);
                Ok(Venue { id, name, seats: read_u16(bytes, pos)?, booked: read_u32(bytes, pos)? })
            };
            let count = read_count(bytes, &mut pos, MAX_VENUES)?;
            VenueAnswer::All { venues: (0..count).map(|_| venue(&mut pos)).collect::<Result<_, CodecError>>()?, may_change }
        }
        2 => {
            let count = read_count(bytes, &mut pos, MAX_OCCURRENCES)?;
            VenueAnswer::Booked((0..count).map(|_| Ok((read_u64(bytes, &mut pos)?, read_u32(bytes, &mut pos)?))).collect::<Result<_, CodecError>>()?)
        }
        3 => {
            let count = read_count(bytes, &mut pos, MAX_VENUES)?;
            VenueAnswer::Free((0..count).map(|_| Ok((read_u32(bytes, &mut pos)?, read_u16(bytes, &mut pos)?))).collect::<Result<_, CodecError>>()?)
        }
        other => return Err(CodecError::BadKind(other)),
    };
    if pos == bytes.len() { Ok((id, answer)) } else { Err(CodecError::TrailingBytes) }
}

fn write_meetings(out: &mut Vec<u8>, meetings: &[u64]) -> Result<(), CodecError> {
    if meetings.is_empty() {
        return Err(CodecError::FieldLength);
    }
    write_count(out, meetings.len(), MAX_OCCURRENCES)?;
    meetings.iter().for_each(|meeting| out.extend_from_slice(&meeting.to_be_bytes()));
    Ok(())
}

fn read_meetings(bytes: &[u8], pos: &mut usize) -> Result<Vec<u64>, CodecError> {
    let count = read_count(bytes, pos, MAX_OCCURRENCES)?;
    if count == 0 {
        return Err(CodecError::FieldLength);
    }
    (0..count).map(|_| read_u64(bytes, pos)).collect()
}

fn read_u16(bytes: &[u8], pos: &mut usize) -> Result<u16, CodecError> {
    Ok(u16::from_be_bytes(read_array::<2>(bytes, pos)?))
}

fn write_count(out: &mut Vec<u8>, count: usize, most: usize) -> Result<(), CodecError> {
    let count = u16::try_from(count).ok().filter(|count| usize::from(*count) <= most).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&count.to_be_bytes());
    Ok(())
}

fn read_count(bytes: &[u8], pos: &mut usize, most: usize) -> Result<u16, CodecError> {
    let count = read_u16(bytes, pos)?;
    if usize::from(count) <= most { Ok(count) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn what_is_asked_about_places_reads_back_whole_and_never_cut_or_too_long() {
        let name = || "North room".to_owned();
        let asks = [
            VenueAsk::List,
            VenueAsk::Add { name: name(), seats: 8 },
            VenueAsk::Change { venue: 3, name: name(), seats: 0 },
            VenueAsk::Remove { venue: 3 },
            VenueAsk::Book { venue: Some(3), meetings: vec![4, 5] },
            VenueAsk::Book { venue: None, meetings: vec![4] },
            VenueAsk::Between { from_ms: 1, to_ms: 2 },
            VenueAsk::Free { meetings: vec![4, 5] },
            VenueAsk::Of { meetings: vec![4] },
        ];
        for ask in asks {
            let request = Request::Venues(ask);
            let bytes = encode_request(7, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((7, request)));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            assert!(decode_request(&[&bytes[..], &[0]].concat()).is_err());
        }
        let many = |count| Request::Venues(VenueAsk::Free { meetings: vec![1; count] });
        assert!(encode_request(1, &many(MAX_OCCURRENCES)).is_ok());
        assert!(encode_request(1, &many(MAX_OCCURRENCES + 1)).is_err() && encode_request(1, &many(0)).is_err());
        let mut bytes = encode_request(1, &many(1)).unwrap();
        bytes[6..8].copy_from_slice(&[0, 0]);
        assert_eq!(decode_request(&bytes[..8]), Err(CodecError::FieldLength));
        bytes[6..8].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(decode_request(&bytes), Err(CodecError::FieldLength), "refused before anything is read");
    }

    #[test]
    fn an_answer_about_places_reads_back_whole_and_nothing_else_is_one() {
        let venue = |id| Venue { id, name: format!("Room {id}"), seats: 8, booked: 70_000 };
        let answers = [
            VenueAnswer::All { venues: vec![venue(1), venue(2)], may_change: true },
            VenueAnswer::All { venues: Vec::new(), may_change: false },
            VenueAnswer::Booked(vec![(4, 1), (5, 2)]),
            VenueAnswer::Free(vec![(1, 2), (2, 0)]),
        ];
        for answer in answers {
            let bytes = encode_venues(9, &answer).unwrap();
            assert_eq!(decode_venues(&bytes), Ok((9, answer)));
            assert!((0..bytes.len()).all(|end| decode_venues(&bytes[..end]).is_err()));
            assert_eq!(decode_venues(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        }
        let many = |count| VenueAnswer::All { venues: vec![venue(1); count], may_change: false };
        assert!(encode_venues(9, &many(MAX_VENUES)).is_ok() && encode_venues(9, &many(MAX_VENUES + 1)).is_err());
    }
}
