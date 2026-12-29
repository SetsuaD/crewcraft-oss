//! The calls a person had or missed, for the Calls page (task T480).
//!
//! Owns: the calls frame. Announced by `more::CALL_HISTORY`. Used by the server's connection and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `ListCalls` (`request::LIST_CALLS`, tag 78): `u8 missed | u64 before`. `missed` 1 asks only for missed calls;
//!   `before` 0 asks for the newest, and a call's id for those that started before it. Answered `Ok { cursor: n }` and then
//!   one calls frame: `u8 tag (159) | u32 id | u8 more | u8 n | n × (u64 call | str room | str started_by | u8 flags |
//!   u64 started_ms | u64 ended_ms | u16 people)`, newest first. `more` 1 says there are older ones. Flag 1 is a video
//!   call, 2 one the person was in, 4 one they missed; no other flag is accepted. `ended_ms` 0 is a call that goes on.
//!   `people` is how many were ever in it.

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of a calls frame.
pub const CALLS_TAG: u8 = 159;
/// The most calls one frame lists.
pub const MAX_LISTED_CALLS: usize = 32;

const VIDEO: u8 = 1;
const JOINED: u8 = 2;
const MISSED: u8 = 4;

/// One call, as the person who asks sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastCall {
    /// Its id. A call that started later has a higher one.
    pub call: u64,
    pub room: String,
    pub started_by: String,
    pub video: bool,
    /// Whether the person was in it.
    pub joined: bool,
    pub missed: bool,
    pub started_ms: u64,
    /// `None` while it goes on.
    pub ended_ms: Option<u64>,
    /// How many people were ever in it.
    pub people: u16,
}

/// The calls frame answering `ListCalls` request `id`. `FieldLength` for more than `MAX_LISTED_CALLS`, and for calls that are
/// not newest first.
pub fn encode_calls(id: u32, more: bool, calls: &[PastCall]) -> Result<Vec<u8>, CodecError> {
    check(calls)?;
    let mut out = vec![CALLS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(u8::from(more));
    out.push(calls.len() as u8);
    for call in calls {
        out.extend_from_slice(&call.call.to_be_bytes());
        write_str(&mut out, &call.room, 1, MAX_NAME)?;
        write_str(&mut out, &call.started_by, 1, MAX_AUTHOR)?;
        let flag = |on: bool, flag: u8| if on { flag } else { 0 };
        out.push(flag(call.video, VIDEO) | flag(call.joined, JOINED) | flag(call.missed, MISSED));
        out.extend_from_slice(&call.started_ms.to_be_bytes());
        out.extend_from_slice(&call.ended_ms.unwrap_or(0).to_be_bytes());
        out.extend_from_slice(&call.people.to_be_bytes());
    }
    Ok(out)
}

/// Read exactly one calls frame: its request id, whether there are older calls, and the calls.
pub fn decode_calls(bytes: &[u8]) -> Result<(u32, bool, Vec<PastCall>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != CALLS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let (id, more) = (read_u32(bytes, &mut pos)?, read_bool(bytes, &mut pos)?);
    let [count] = read_array::<1>(bytes, &mut pos)?;
    let mut calls = Vec::new();
    for _ in 0..count {
        let call = read_u64(bytes, &mut pos)?;
        let (room, started_by) = (read_string(bytes, &mut pos, 1, MAX_NAME)?, read_string(bytes, &mut pos, 1, MAX_AUTHOR)?);
        let [flags] = read_array::<1>(bytes, &mut pos)?;
        if flags & !(VIDEO | JOINED | MISSED) != 0 {
            return Err(CodecError::BadKind(flags));
        }
        calls.push(PastCall {
            call,
            room,
            started_by,
            video: flags & VIDEO != 0,
            joined: flags & JOINED != 0,
            missed: flags & MISSED != 0,
            started_ms: read_u64(bytes, &mut pos)?,
            ended_ms: Some(read_u64(bytes, &mut pos)?).filter(|ms| *ms != 0),
            people: u16::from_be_bytes(read_array(bytes, &mut pos)?),
        });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check(&calls)?;
    Ok((id, more, calls))
}

fn check(calls: &[PastCall]) -> Result<(), CodecError> {
    let newest_first = calls.iter().zip(calls.iter().skip(1)).all(|(newer, older)| newer.call > older.call);
    if newest_first && calls.len() <= MAX_LISTED_CALLS { Ok(()) } else { Err(CodecError::FieldLength) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn call(id: u64, joined: bool, ended_ms: Option<u64>) -> PastCall {
        let missed = !joined && ended_ms.is_some();
        PastCall {
            call: id,
            room: "general".into(),
            started_by: "bo".into(),
            video: id.is_multiple_of(2),
            joined,
            missed,
            started_ms: 5,
            ended_ms,
            people: 3,
        }
    }

    #[test]
    fn the_request_and_the_frame_come_back_as_they_were() {
        for missed in [false, true] {
            let request = Request::ListCalls { missed, before: 9 };
            let bytes = encode_request(2, &request).unwrap();
            assert_eq!(decode_request(&bytes).unwrap(), (2, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        let calls = vec![call(8, true, None), call(5, false, Some(9)), call(2, true, Some(7))];
        let bytes = encode_calls(4, true, &calls).unwrap();
        assert_eq!(decode_calls(&bytes).unwrap(), (4, true, calls));
        assert!((0..bytes.len()).all(|end| decode_calls(&bytes[..end]).is_err()));
        assert_eq!(decode_calls(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
    }

    #[test]
    fn calls_out_of_order_too_many_and_unknown_flags_are_refused() {
        assert!(encode_calls(1, false, &[call(2, true, None), call(2, true, None)]).is_err());
        let many: Vec<PastCall> = (1..=MAX_LISTED_CALLS as u64 + 1).rev().map(|id| call(id, true, None)).collect();
        assert!(encode_calls(1, false, &many).is_err());
        assert!(encode_calls(1, false, &many[1..]).is_ok());
        let mut bytes = encode_calls(1, false, &[call(1, false, None)]).unwrap();
        let flags = bytes.iter().rposition(|byte| *byte == b'o').unwrap() + 1;
        bytes[flags] = 8;
        assert_eq!(decode_calls(&bytes), Err(CodecError::BadKind(8)));
    }
}
