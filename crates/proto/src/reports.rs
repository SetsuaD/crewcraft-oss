//! Messages people reported to the moderators (task T486).
//!
//! Owns: a report as a moderator reads it, what they can do with one, and the frame that answers. Announced by
//! `more::REPORTS`. Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8). Request `Report` (tag 83): `str room | u64 target |
//! str reason`, answered `Ok { cursor: 0 }`. Request `Reports` (tag 84): `u8 what | u64 number`; what is 0 only read them,
//! 1 close every report of the message that report `number` is of, 2 delete that message first. Answered
//! `Ok { cursor: 0 }` and one frame: `u8 tag (163) | u32 id | u32 open | u8 n | n × report`, the oldest first. A report is
//! `u64 number | str room | u8 deletable (0 or 1) | str author | str reporter | u64 reported_ms | str text | str reason`.

use crate::message::CodecError;
use crate::new_room::MAX_ROOM_NAME;
use crate::request::{MAX_AUTHOR, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const REPORTS_TAG: u8 = 163;
/// The most bytes a person writes about a message they report.
pub const MAX_REASON: usize = 1_000;
/// The most bytes of the message a report carries.
pub const MAX_REPORTED: usize = 4_000;
/// The most reports in one frame.
pub const MAX_LISTED_REPORTS: usize = 20;

/// What a moderator does with a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    /// Close it: nothing is to be done.
    Close,
    /// Delete the message for everyone, and close it.
    Delete,
}

/// One open report. `Debug` never shows what anybody wrote.
#[derive(Clone, PartialEq, Eq)]
pub struct Report {
    pub number: u64,
    /// The name of the room, or nothing for a direct message.
    pub room: String,
    /// Whether the message is still there and can be deleted.
    pub deletable: bool,
    pub author: String,
    pub reporter: String,
    pub reported_ms: u64,
    /// What the message said when it was reported, as plain text.
    pub text: String,
    /// What the reporter wrote about it; may be empty.
    pub reason: String,
}

impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Report").field("number", &self.number).finish_non_exhaustive()
    }
}

/// The open reports: how many there are, and the oldest of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reports {
    pub open: u32,
    pub listed: Vec<Report>,
}

pub fn encode_reports(id: u32, reports: &Reports) -> Result<Vec<u8>, CodecError> {
    let count = u8::try_from(reports.listed.len()).ok().filter(|count| usize::from(*count) <= MAX_LISTED_REPORTS).ok_or(CodecError::FieldLength)?;
    let mut out = vec![REPORTS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&reports.open.to_be_bytes());
    out.push(count);
    for report in &reports.listed {
        out.extend_from_slice(&report.number.to_be_bytes());
        write_str(&mut out, &report.room, 0, MAX_ROOM_NAME)?;
        out.push(u8::from(report.deletable));
        write_str(&mut out, &report.author, 1, MAX_AUTHOR)?;
        write_str(&mut out, &report.reporter, 1, MAX_AUTHOR)?;
        out.extend_from_slice(&report.reported_ms.to_be_bytes());
        write_str(&mut out, &report.text, 0, MAX_REPORTED)?;
        write_str(&mut out, &report.reason, 0, MAX_REASON)?;
    }
    Ok(out)
}

pub fn decode_reports(bytes: &[u8]) -> Result<(u32, Reports), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != REPORTS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let open = read_u32(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) > MAX_LISTED_REPORTS {
        return Err(CodecError::FieldLength);
    }
    let report = |_| {
        Ok(Report {
            number: read_u64(bytes, &mut pos)?,
            room: read_string(bytes, &mut pos, 0, MAX_ROOM_NAME)?,
            deletable: read_bool(bytes, &mut pos)?,
            author: read_string(bytes, &mut pos, 1, MAX_AUTHOR)?,
            reporter: read_string(bytes, &mut pos, 1, MAX_AUTHOR)?,
            reported_ms: read_u64(bytes, &mut pos)?,
            text: read_string(bytes, &mut pos, 0, MAX_REPORTED)?,
            reason: read_string(bytes, &mut pos, 0, MAX_REASON)?,
        })
    };
    let listed = (0..count).map(report).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Reports { open, listed }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{MAX_LISTED_REPORTS, Report, Reports, decode_reports, encode_reports};
    use crate::message::CodecError;

    fn report(number: u64) -> Report {
        let (author, reporter) = ("bo@example.org".to_owned(), "ana@example.org".to_owned());
        Report {
            number,
            room: "Plans".to_owned(),
            deletable: true,
            author,
            reporter,
            reported_ms: 5,
            text: "Words".to_owned(),
            reason: String::new(),
        }
    }

    #[test]
    fn a_frame_comes_back_and_a_damaged_one_does_not() {
        let reports = Reports { open: 7, listed: vec![report(1), Report { room: String::new(), deletable: false, ..report(2) }] };
        let bytes = encode_reports(9, &reports).unwrap();
        assert_eq!(decode_reports(&bytes), Ok((9, reports)));
        (0..bytes.len()).for_each(|end| assert!(decode_reports(&bytes[..end]).is_err(), "{end}"));
        assert_eq!(decode_reports(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        let many = Reports { open: 99, listed: vec![report(1); MAX_LISTED_REPORTS + 1] };
        assert_eq!(encode_reports(9, &many), Err(CodecError::FieldLength));
        // The number of reports is the tenth byte.
        let mut full = encode_reports(9, &Reports { open: 99, listed: vec![report(1); MAX_LISTED_REPORTS] }).unwrap();
        full[9] += 1;
        full.extend_from_slice(&bytes[10..]);
        assert_eq!(decode_reports(&full), Err(CodecError::FieldLength));
        assert!(!format!("{:?}", report(1)).contains("Words"));
    }
}
