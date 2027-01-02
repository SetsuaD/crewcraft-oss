//! Meetings that repeat (docs/MEETINGS.md, task T569), announced by `more::MEETING_SERIES`. A series is ordinary meetings
//! made together: each has its own number, version, call, notes and roles, and `MeetingSave` and `MeetingCancel` change one
//! of them. This request makes them, tells which belong together, and changes or cancels several at once. When each begins
//! is worked out by the app, in the time zone of the person, because the server knows no time zones.
//!
//! Owns: `SeriesAct`, `Moved`, `Occurrence` and their codec. Used by: `request` (the request), the server's connection and
//! the client (the frame).
//!
//! - request `MeetingSeries` (`request::MEETING_SERIES`, tag 123): `u8 what`, then
//!   - 1 make: `str room | u8 every | about | u16 n | n x u64 start_ms`
//!   - 2 which of the meetings of a time are of a series: `u64 from_ms | u64 to_ms`, as in `MeetingList`
//!   - 3 those from meeting `meeting` on: `u64 meeting`
//!   - 4 change: `about | u16 n | n x (u64 meeting | u64 version | u64 start_ms)`
//!   - 5 cancel: `u16 n | n x (u64 meeting | u64 version)`
//!   - 6 plan anew, announced by `more::SERIES_PLANS` (task T646): `u8 every | about | u16 n | n x (u64 meeting | u64
//!     version | u64 start_ms) | u16 c | c x (u64 meeting | u64 version) | u16 s | s x u64 start_ms`: those that stay, which
//!     are changed as by 4, those that are cancelled, and when there are more. `c` and `s` can be 0
//!
//!   `about` is `u16 duration | str title | str agenda`, as in `MeetingSave`. 4, 5 and 6 do all of it or nothing.
//! - its answer is `Ok { cursor: n }`, then the series frame: `u8 194 | u32 id | u16 n | n x (u64 meeting | u64 version |
//!   u64 start_ms | u8 every)`, by start: the meetings made, asked for or changed, those that stay after 6; none after a cancel.

use crate::later::{Every, MAX_TIMES};
use crate::meeting::{MAX_DURATION, MAX_TITLE_BYTES};
use crate::message::{CodecError, MAX_BODY, MAX_NAME};
use crate::request::{read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a series frame.
pub const SERIES_TAG: u8 = 194;
/// The most meetings of one series: the first, and one every day for a year.
pub const MAX_OCCURRENCES: usize = 1 + MAX_TIMES;

/// What the meetings of a series have in common.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// Minutes, 1 to `meeting::MAX_DURATION`.
    pub duration: u16,
    pub title: String,
    pub agenda: String,
}

/// A meeting last seen at `version`, and when it begins from now on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub meeting: u64,
    pub version: u64,
    pub start_ms: u64,
}

/// What a `MeetingSeries` request asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesAct {
    /// Schedule a meeting in `room` at each of `starts`, which go up.
    Make { room: String, every: Every, about: About, starts: Vec<u64> },
    /// Those between two times that are of a series.
    Between { from_ms: u64, to_ms: u64 },
    /// The meetings of its series from this one on that can still be changed.
    From { meeting: u64 },
    /// Change several of one series.
    Change { about: About, meetings: Vec<Moved> },
    /// Cancel several of one series, each last seen at a version.
    Cancel { meetings: Vec<(u64, u64)> },
    /// From now on one of each `every`: several of one series stay and are changed, others are `cancelled`, each last seen at
    /// a version, and there are more at each of `starts`, which go up.
    Plan { every: Every, about: About, meetings: Vec<Moved>, cancelled: Vec<(u64, u64)>, starts: Vec<u64> },
}

/// A meeting of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occurrence {
    pub meeting: u64,
    pub version: u64,
    pub start_ms: u64,
    /// How often there is one, as whoever made the series chose it. Only for people to read.
    pub every: Every,
}

pub(crate) fn write_series(out: &mut Vec<u8>, act: &SeriesAct) -> Result<(), CodecError> {
    match act {
        SeriesAct::Make { room, every, about, starts } => {
            out.push(1);
            write_str(out, room, 1, MAX_NAME)?;
            out.push(every.code());
            write_about(out, about)?;
            write_count(out, starts.len())?;
            starts.iter().for_each(|start_ms| write_u64(out, *start_ms));
        }
        SeriesAct::Between { from_ms, to_ms } => {
            out.push(2);
            [from_ms, to_ms].into_iter().for_each(|at_ms| write_u64(out, *at_ms));
        }
        SeriesAct::From { meeting } => {
            out.push(3);
            write_u64(out, *meeting);
        }
        SeriesAct::Change { about, meetings } => {
            out.push(4);
            write_about(out, about)?;
            write_moved(out, meetings)?;
        }
        SeriesAct::Cancel { meetings } => {
            out.push(5);
            write_count(out, meetings.len())?;
            write_seen(out, meetings);
        }
        SeriesAct::Plan { every, about, meetings, cancelled, starts } => {
            out.extend([6, every.code()]);
            write_about(out, about)?;
            write_moved(out, meetings)?;
            write_any(out, cancelled.len())?;
            write_seen(out, cancelled);
            write_any(out, starts.len())?;
            starts.iter().for_each(|start_ms| write_u64(out, *start_ms));
        }
    }
    Ok(())
}

fn write_moved(out: &mut Vec<u8>, meetings: &[Moved]) -> Result<(), CodecError> {
    write_count(out, meetings.len())?;
    meetings.iter().flat_map(|one| [one.meeting, one.version, one.start_ms]).for_each(|number| write_u64(out, number));
    Ok(())
}

fn write_seen(out: &mut Vec<u8>, meetings: &[(u64, u64)]) {
    meetings.iter().flat_map(|(meeting, version)| [*meeting, *version]).for_each(|number| write_u64(out, number));
}

pub(crate) fn read_series(bytes: &[u8], pos: &mut usize) -> Result<SeriesAct, CodecError> {
    let [what] = read_array::<1>(bytes, pos)?;
    Ok(match what {
        1 => {
            let room = read_string(bytes, pos, 1, MAX_NAME)?;
            let [every] = read_array::<1>(bytes, pos)?;
            let every = Every::from_code(every)?;
            let about = read_about(bytes, pos)?;
            let starts = (0..read_count(bytes, pos)?).map(|_| read_u64(bytes, pos)).collect::<Result<_, _>>()?;
            SeriesAct::Make { room, every, about, starts }
        }
        2 => SeriesAct::Between { from_ms: read_u64(bytes, pos)?, to_ms: read_u64(bytes, pos)? },
        3 => SeriesAct::From { meeting: read_u64(bytes, pos)? },
        4 => SeriesAct::Change { about: read_about(bytes, pos)?, meetings: read_moved(bytes, pos)? },
        5 => {
            let count = read_count(bytes, pos)?;
            SeriesAct::Cancel { meetings: read_seen(bytes, pos, count)? }
        }
        6 => {
            let [every] = read_array::<1>(bytes, pos)?;
            let (every, about, meetings) = (Every::from_code(every)?, read_about(bytes, pos)?, read_moved(bytes, pos)?);
            let count = read_any(bytes, pos)?;
            let cancelled = read_seen(bytes, pos, count)?;
            let starts = (0..read_any(bytes, pos)?).map(|_| read_u64(bytes, pos)).collect::<Result<_, _>>()?;
            SeriesAct::Plan { every, about, meetings, cancelled, starts }
        }
        other => return Err(CodecError::BadKind(other)),
    })
}

fn read_moved(bytes: &[u8], pos: &mut usize) -> Result<Vec<Moved>, CodecError> {
    let count = read_count(bytes, pos)?;
    let one = |_| Ok(Moved { meeting: read_u64(bytes, pos)?, version: read_u64(bytes, pos)?, start_ms: read_u64(bytes, pos)? });
    (0..count).map(one).collect()
}

fn read_seen(bytes: &[u8], pos: &mut usize, count: u16) -> Result<Vec<(u64, u64)>, CodecError> {
    (0..count).map(|_| Ok((read_u64(bytes, pos)?, read_u64(bytes, pos)?))).collect()
}

/// Encode the series frame answering request `id`.
pub fn encode_series(id: u32, meetings: &[Occurrence]) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![SERIES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    let count = u16::try_from(meetings.len()).ok().filter(|count| usize::from(*count) <= MAX_OCCURRENCES);
    out.extend_from_slice(&count.ok_or(CodecError::FieldLength)?.to_be_bytes());
    for one in meetings {
        [one.meeting, one.version, one.start_ms].into_iter().for_each(|number| write_u64(&mut out, number));
        out.push(one.every.code());
    }
    Ok(out)
}

/// Decode exactly one series frame: its request id and the meetings.
pub fn decode_series(bytes: &[u8]) -> Result<(u32, Vec<Occurrence>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != SERIES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = u16::from_be_bytes(read_array::<2>(bytes, &mut pos)?);
    if usize::from(count) > MAX_OCCURRENCES {
        return Err(CodecError::FieldLength);
    }
    let mut meetings = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let (meeting, version, start_ms) = (read_u64(bytes, &mut pos)?, read_u64(bytes, &mut pos)?, read_u64(bytes, &mut pos)?);
        let [every] = read_array::<1>(bytes, &mut pos)?;
        meetings.push(Occurrence { meeting, version, start_ms, every: Every::from_code(every)? });
    }
    if pos == bytes.len() { Ok((id, meetings)) } else { Err(CodecError::TrailingBytes) }
}

fn write_u64(out: &mut Vec<u8>, number: u64) {
    out.extend_from_slice(&number.to_be_bytes());
}

/// How many meetings follow: at least one.
fn write_count(out: &mut Vec<u8>, count: usize) -> Result<(), CodecError> {
    if count == 0 { Err(CodecError::FieldLength) } else { write_any(out, count) }
}

fn read_count(bytes: &[u8], pos: &mut usize) -> Result<u16, CodecError> {
    read_any(bytes, pos).and_then(|count| if count == 0 { Err(CodecError::FieldLength) } else { Ok(count) })
}

/// How many meetings follow, which can be none.
fn write_any(out: &mut Vec<u8>, count: usize) -> Result<(), CodecError> {
    let count = u16::try_from(count).ok().filter(|count| usize::from(*count) <= MAX_OCCURRENCES);
    out.extend_from_slice(&count.ok_or(CodecError::FieldLength)?.to_be_bytes());
    Ok(())
}

fn read_any(bytes: &[u8], pos: &mut usize) -> Result<u16, CodecError> {
    let count = u16::from_be_bytes(read_array::<2>(bytes, pos)?);
    if usize::from(count) <= MAX_OCCURRENCES { Ok(count) } else { Err(CodecError::FieldLength) }
}

fn write_about(out: &mut Vec<u8>, about: &About) -> Result<(), CodecError> {
    if !(1..=MAX_DURATION).contains(&about.duration) {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&about.duration.to_be_bytes());
    write_str(out, &about.title, 1, MAX_TITLE_BYTES)?;
    write_str(out, &about.agenda, 0, MAX_BODY)
}

fn read_about(bytes: &[u8], pos: &mut usize) -> Result<About, CodecError> {
    let duration = u16::from_be_bytes(read_array::<2>(bytes, pos)?);
    if !(1..=MAX_DURATION).contains(&duration) {
        return Err(CodecError::FieldLength);
    }
    Ok(About { duration, title: read_string(bytes, pos, 1, MAX_TITLE_BYTES)?, agenda: read_string(bytes, pos, 0, MAX_BODY)? })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn about() -> About {
        About { duration: 30, title: "Monday round".into(), agenda: "Who is where".into() }
    }

    #[test]
    fn what_is_asked_about_a_series_survives_the_wire_and_is_not_read_when_cut_or_too_long() {
        let one = Moved { meeting: 4, version: 2, start_ms: 8 };
        let acts = [
            SeriesAct::Make { room: "plans".into(), every: Every::Week, about: about(), starts: vec![5, 6, 7] },
            SeriesAct::Between { from_ms: 1, to_ms: 2 },
            SeriesAct::From { meeting: 9 },
            SeriesAct::Change { about: about(), meetings: vec![one] },
            SeriesAct::Cancel { meetings: vec![(4, 2), (5, 1)] },
            SeriesAct::Plan { every: Every::Day, about: about(), meetings: vec![one], cancelled: vec![(6, 3)], starts: vec![7, 8] },
            SeriesAct::Plan { every: Every::Day, about: about(), meetings: vec![one], cancelled: vec![], starts: vec![] },
        ];
        for act in acts {
            let request = Request::MeetingSeries(act);
            let bytes = encode_request(7, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (7, request));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err(), "{end}");
            }
            assert!(decode_request(&[&bytes[..], &[0]].concat()).is_err());
        }
        let many = |count| Request::MeetingSeries(SeriesAct::Cancel { meetings: vec![(1, 1); count] });
        assert!(encode_request(1, &many(MAX_OCCURRENCES)).is_ok());
        assert!(encode_request(1, &many(MAX_OCCURRENCES + 1)).is_err() && encode_request(1, &many(0)).is_err());
        // A count that says more than may be is refused before anything is read.
        let mut none = encode_request(1, &many(1)).unwrap();
        none[6..8].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(decode_request(&none), Err(CodecError::FieldLength));
    }

    #[test]
    fn a_series_frame_survives_the_wire_and_nothing_else_is_one() {
        let meetings = vec![
            Occurrence { meeting: 1, version: 1, start_ms: 10, every: Every::Month },
            Occurrence { meeting: 2, version: 3, start_ms: 20, every: Every::Month },
        ];
        let bytes = encode_series(9, &meetings).unwrap();
        assert_eq!(decode_series(&bytes).unwrap(), (9, meetings.clone()));
        for end in 0..bytes.len() {
            assert!(decode_series(&bytes[..end]).is_err(), "{end}");
        }
        assert_eq!(decode_series(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert!(encode_series(9, &vec![meetings[0]; MAX_OCCURRENCES + 1]).is_err());
        let mut many = bytes.clone();
        many[5..7].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(decode_series(&many), Err(CodecError::FieldLength), "refused before anything is read");
        let mut other = bytes;
        other[0] = crate::meeting::MEETINGS_TAG;
        assert!(decode_series(&other).is_err());
    }
}
