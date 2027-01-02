//! How the sound of a call was for one person (task T580, docs/CALLS.md): what their app says once, when it leaves the call.
//!
//! Owns: the fields of request `CallReport`. Announced by `more::CALL_REPORTS`. Used by the app that measures it and by the
//! server, which adds it to the counts of a day and keeps nothing else of it.
//!
//! Wire (integers big-endian):
//! - request `CallReport` (`request::CALL_REPORT`, tag 128): `u64 call | u8 reached (0 to 2) | u32 waited_ms | u32 connected_s |
//!   u32 poor_s | u16 cuts | u8 microphone (0 to 2) | u8 speaker (0 to 2)`. Answered `Ok { cursor: 0 }`. `connected_s`,
//!   `poor_s` and `cuts` are 0 unless `reached` is 2, and `poor_s` is at most `connected_s`.

use crate::message::CodecError;
use crate::request::{read_array, read_u32};

/// How far the sound of a call came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reached {
    /// The server never got an answer from its media server.
    Nothing = 0,
    /// The media server answered, but nothing came through between it and the app.
    Answer = 1,
    Connected = 2,
}

/// Whether a microphone or a speaker could be used at some time in the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Worked {
    Yes = 0,
    /// There was none, or it did not open.
    No = 1,
    /// The person or their system does not let the app use it.
    Denied = 2,
}

/// How the sound of one call was for one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallReport {
    pub reached: Reached,
    /// Until the first connection, or without one until the person was out of the call.
    pub waited_ms: u32,
    /// Seconds with a connection that were looked at.
    pub connected_s: u32,
    /// Those of them in which words went missing or came late.
    pub poor_s: u32,
    /// How often the connection was lost.
    pub cuts: u16,
    pub microphone: Worked,
    pub speaker: Worked,
}

impl CallReport {
    /// Whether these can be the numbers of one call.
    pub fn valid(&self) -> bool {
        self.poor_s <= self.connected_s && (self.reached == Reached::Connected || (self.connected_s, self.cuts) == (0, 0))
    }
}

/// Append the fields of a report. `FieldLength` for one that is not valid.
pub fn write_report(out: &mut Vec<u8>, report: &CallReport) -> Result<(), CodecError> {
    if !report.valid() {
        return Err(CodecError::FieldLength);
    }
    out.push(report.reached as u8);
    for number in [report.waited_ms, report.connected_s, report.poor_s] {
        out.extend_from_slice(&number.to_be_bytes());
    }
    out.extend_from_slice(&report.cuts.to_be_bytes());
    out.extend_from_slice(&[report.microphone as u8, report.speaker as u8]);
    Ok(())
}

/// Read what `write_report` wrote.
pub fn read_report(bytes: &[u8], pos: &mut usize) -> Result<CallReport, CodecError> {
    let reached = match u8::from_be_bytes(read_array(bytes, pos)?) {
        0 => Reached::Nothing,
        1 => Reached::Answer,
        2 => Reached::Connected,
        other => return Err(CodecError::BadKind(other)),
    };
    let (waited_ms, connected_s, poor_s) = (read_u32(bytes, pos)?, read_u32(bytes, pos)?, read_u32(bytes, pos)?);
    let cuts = u16::from_be_bytes(read_array(bytes, pos)?);
    let report =
        CallReport { reached, waited_ms, connected_s, poor_s, cuts, microphone: read_worked(bytes, pos)?, speaker: read_worked(bytes, pos)? };
    if report.valid() { Ok(report) } else { Err(CodecError::FieldLength) }
}

fn read_worked(bytes: &[u8], pos: &mut usize) -> Result<Worked, CodecError> {
    match u8::from_be_bytes(read_array(bytes, pos)?) {
        0 => Ok(Worked::Yes),
        1 => Ok(Worked::No),
        2 => Ok(Worked::Denied),
        other => Err(CodecError::BadKind(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    #[test]
    fn a_report_round_trips_and_impossible_ones_are_refused() -> Result<(), CodecError> {
        let good = CallReport {
            reached: Reached::Connected,
            waited_ms: 700,
            connected_s: 60,
            poor_s: 60,
            cuts: u16::MAX,
            microphone: Worked::Denied,
            speaker: Worked::No,
        };
        let never = CallReport { reached: Reached::Answer, connected_s: 0, poor_s: 0, cuts: 0, ..good };
        for report in [good, never] {
            let request = Request::CallReport { call: 9, report };
            let bytes = encode_request(7, &request)?;
            assert_eq!(decode_request(&bytes)?, (7, request));
            for end in 0..bytes.len() {
                assert!(decode_request(&bytes[..end]).is_err());
            }
            assert_eq!(decode_request(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        }
        for wrong in [CallReport { poor_s: 61, ..good }, CallReport { cuts: 1, ..never }, CallReport { connected_s: 1, ..never }] {
            assert_eq!(encode_request(7, &Request::CallReport { call: 9, report: wrong }), Err(CodecError::FieldLength));
        }
        // The same numbers from another program: more poor seconds than seconds, and an unknown state.
        let bytes = encode_request(7, &Request::CallReport { call: 9, report: good })?;
        let last = bytes.len() - 1;
        for (at, value, why) in [(last - 4, 61, CodecError::FieldLength), (last, 3, CodecError::BadKind(3)), (13, 3, CodecError::BadKind(3))] {
            let mut bytes = bytes.clone();
            bytes[at] = value;
            assert_eq!(decode_request(&bytes), Err(why));
        }
        Ok(())
    }
}
