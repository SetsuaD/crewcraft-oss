//! Who came to a meeting, and when (task T557).
//!
//! Owns: the attendance frame. Announced by `more::ATTENDANCE`. Used by the server's connection and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `Attendance` (`request::ATTENDANCE`, tag 116): `u64 meeting`. Answered `Ok { cursor: n }` and then one
//!   attendance frame: `u8 tag (186) | u32 id | u64 started_ms | u64 ended_ms | u8 more | u16 n | n × (str name | u8 flags |
//!   u64 came_ms | u64 left_ms | u64 stayed_ms)`, in the order they came. `ended_ms` 0 is a meeting that goes on, and
//!   `left_ms` 0 somebody who is still there. `more` 1 says that there were more people than one frame lists. Flag 1 is a
//!   guest, whose name is the one they gave; no other flag is accepted. For a meeting nobody has joined yet the list is
//!   empty and `started_ms` 0.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of an attendance frame.
pub const ATTENDANCE_TAG: u8 = 186;
/// The most people one frame lists: a room's members and a meeting's guests are fewer.
pub const MAX_ATTENDED: usize = 1024;

const GUEST: u8 = 1;

/// One person who was in a meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attended {
    /// Their address, or the name a guest gave.
    pub name: String,
    pub guest: bool,
    /// When they first came.
    pub came_ms: u64,
    /// When they last left. `None` while they are there.
    pub left_ms: Option<u64>,
    /// How long they were there in all: less than from `came_ms` to `left_ms` for somebody who was away in between.
    pub stayed_ms: u64,
}

/// Who came to a meeting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attendance {
    /// When the first person joined.
    pub started_ms: u64,
    /// When the last one left. `None` while it goes on.
    pub ended_ms: Option<u64>,
    /// In the order they came.
    pub people: Vec<Attended>,
    /// Whether more people came than are listed.
    pub more: bool,
}

/// The attendance frame answering `Attendance` request `id`. `FieldLength` for more than `MAX_ATTENDED` people.
pub fn encode_attendance(id: u32, attendance: &Attendance) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(attendance.people.len()).ok().filter(|count| usize::from(*count) <= MAX_ATTENDED).ok_or(CodecError::FieldLength)?;
    let mut out = vec![ATTENDANCE_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&attendance.started_ms.to_be_bytes());
    out.extend_from_slice(&attendance.ended_ms.unwrap_or(0).to_be_bytes());
    out.push(u8::from(attendance.more));
    out.extend_from_slice(&count.to_be_bytes());
    for person in &attendance.people {
        write_str(&mut out, &person.name, 1, MAX_AUTHOR)?;
        out.push(if person.guest { GUEST } else { 0 });
        for ms in [person.came_ms, person.left_ms.unwrap_or(0), person.stayed_ms] {
            out.extend_from_slice(&ms.to_be_bytes());
        }
    }
    Ok(out)
}

/// Read exactly one attendance frame, and the id of the request it answers.
pub fn decode_attendance(bytes: &[u8]) -> Result<(u32, Attendance), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != ATTENDANCE_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let some = |ms: u64| Some(ms).filter(|ms| *ms != 0);
    let started_ms = read_u64(bytes, &mut pos)?;
    let ended_ms = some(read_u64(bytes, &mut pos)?);
    let more = read_bool(bytes, &mut pos)?;
    let count = u16::from_be_bytes(read_array(bytes, &mut pos)?);
    if usize::from(count) > MAX_ATTENDED {
        return Err(CodecError::FieldLength);
    }
    let mut people = Vec::new();
    for _ in 0..count {
        let name = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
        let [flags] = read_array::<1>(bytes, &mut pos)?;
        if flags & !GUEST != 0 {
            return Err(CodecError::BadKind(flags));
        }
        let came_ms = read_u64(bytes, &mut pos)?;
        let left_ms = some(read_u64(bytes, &mut pos)?);
        people.push(Attended { name, guest: flags & GUEST != 0, came_ms, left_ms, stayed_ms: read_u64(bytes, &mut pos)? });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Attendance { started_ms, ended_ms, people, more }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn person(name: &str, guest: bool, left_ms: Option<u64>) -> Attended {
        Attended { name: name.into(), guest, came_ms: 5, left_ms, stayed_ms: 3 }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        let request = Request::Attendance { meeting: 9 };
        let bytes = encode_request(2, &request).unwrap();
        assert_eq!(decode_request(&bytes).unwrap(), (2, request));
        assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        for ended_ms in [None, Some(11)] {
            let people = vec![person("ana@example.org", false, None), person("Zoe", true, Some(8))];
            let attendance = Attendance { started_ms: 5, ended_ms, people, more: ended_ms.is_none() };
            let bytes = encode_attendance(4, &attendance).unwrap();
            assert_eq!(decode_attendance(&bytes).unwrap(), (4, attendance));
            assert!((0..bytes.len()).all(|end| decode_attendance(&bytes[..end]).is_err()));
            assert_eq!(decode_attendance(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        }
    }

    #[test]
    fn a_full_list_fits_one_frame_and_unknown_flags_are_refused() {
        let longest = person(&"a".repeat(MAX_AUTHOR), false, Some(8));
        let mut attendance = Attendance { people: vec![longest; MAX_ATTENDED], ..Attendance::default() };
        assert!(encode_attendance(1, &attendance).unwrap().len() <= crate::frame::MAX_FRAME);
        attendance.people.push(person("bo", false, None));
        assert_eq!(encode_attendance(1, &attendance), Err(CodecError::FieldLength));
        let mut bytes = encode_attendance(1, &Attendance { people: vec![person("bo", false, None)], ..Attendance::default() }).unwrap();
        let flags = bytes.iter().rposition(|byte| *byte == b'o').unwrap() + 1;
        bytes[flags] = 2;
        assert_eq!(decode_attendance(&bytes), Err(CodecError::BadKind(2)));
    }
}
