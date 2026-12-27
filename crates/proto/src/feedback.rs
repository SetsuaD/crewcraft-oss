//! Feedback about the app itself (task T506, REQUIREMENTS 2.11): a person says that something does not work or what they
//! would like, and the server passes it on to whoever its operator chose. Announced by `more::FEEDBACK`, which a server
//! grants only when it has somewhere to send feedback.
//!
//! Wire (integers big-endian; `str` is a `u16` length then that many bytes of UTF-8):
//! - request `Feedback` (`request::FEEDBACK`, tag 95): `u8 kind | str title (1 to MAX_TITLE) | str details (1 to
//!   MAX_DETAILS) | str place (0 to MAX_FACT) | str version (0 to MAX_FACT) | str platform (0 to MAX_FACT) | u32 n | n
//!   bytes of a PNG picture`, `n` at most `MAX_PICTURE`, 0 for none. `kind` is 0 for an idea, and 1 to 4 for a problem,
//!   from one that hardly matters to one that stops everybody.
//! - answered `Ok { cursor: 0 }` and then one feedback frame: `u8 tag (170) | u32 id | u8 outcome | str text (0 to
//!   MAX_ANSWER)`. The outcome is 0 taken, with the number it was given (it may be empty); 1 too many from this person for
//!   now; 2 refused, with why; 3 it could not be passed on.

use crate::message::CodecError;
use crate::request::{read_array, read_string, read_u32, write_str};

/// The first byte of a feedback frame.
pub const FEEDBACK_TAG: u8 = 170;
/// Longest title, in bytes: 200 characters of any script.
pub const MAX_TITLE: usize = 800;
/// Longest details, in bytes: 4,000 characters of any script.
pub const MAX_DETAILS: usize = 16_000;
/// Longest place, version or platform, in bytes.
pub const MAX_FACT: usize = 64;
/// Largest picture, in bytes: what fits a frame beside the longest text.
pub const MAX_PICTURE: usize = 900 * 1024;
/// Longest number or reason in the answer, in bytes.
pub const MAX_ANSWER: usize = 300;
/// How every PNG file starts.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// How much a problem gets in the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Little,
    Annoying,
    /// The person cannot do their work.
    StopsMe,
    /// Nobody can use it.
    StopsAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Idea,
    Problem(Severity),
}

/// What a person says about the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feedback {
    pub kind: Kind,
    pub title: String,
    pub details: String,
    /// The part of the app they were in, such as "Calendar". Never the name of a room or a person.
    pub place: String,
    /// The app's version; empty for one built from source.
    pub version: String,
    /// The system it runs on.
    pub platform: String,
    /// A PNG picture; empty for none.
    pub picture: Vec<u8>,
}

/// What became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// It arrived, and is known there by this number, which may be empty.
    Taken { number: String },
    /// This person has sent as many as one may for now.
    TooMany,
    /// It was not taken as it is, and why.
    Refused { why: String },
    /// It could not be passed on.
    Unreachable,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Self::Idea => 0,
            Self::Problem(Severity::Little) => 1,
            Self::Problem(Severity::Annoying) => 2,
            Self::Problem(Severity::StopsMe) => 3,
            Self::Problem(Severity::StopsAll) => 4,
        }
    }

    fn of(code: u8) -> Result<Self, CodecError> {
        Ok(match code {
            0 => Self::Idea,
            1 => Self::Problem(Severity::Little),
            2 => Self::Problem(Severity::Annoying),
            3 => Self::Problem(Severity::StopsMe),
            4 => Self::Problem(Severity::StopsAll),
            other => return Err(CodecError::BadKind(other)),
        })
    }
}

fn picture_ok(picture: &[u8]) -> bool {
    picture.is_empty() || (picture.len() <= MAX_PICTURE && picture.starts_with(PNG))
}

pub(crate) fn write_feedback(out: &mut Vec<u8>, feedback: &Feedback) -> Result<(), CodecError> {
    if !picture_ok(&feedback.picture) {
        return Err(CodecError::FieldLength);
    }
    out.push(feedback.kind.code());
    write_str(out, &feedback.title, 1, MAX_TITLE)?;
    write_str(out, &feedback.details, 1, MAX_DETAILS)?;
    for fact in [&feedback.place, &feedback.version, &feedback.platform] {
        write_str(out, fact, 0, MAX_FACT)?;
    }
    out.extend_from_slice(&(feedback.picture.len() as u32).to_be_bytes());
    out.extend_from_slice(&feedback.picture);
    Ok(())
}

pub(crate) fn read_feedback(bytes: &[u8], pos: &mut usize) -> Result<Feedback, CodecError> {
    let [kind] = read_array(bytes, pos)?;
    let kind = Kind::of(kind)?;
    let title = read_string(bytes, pos, 1, MAX_TITLE)?;
    let details = read_string(bytes, pos, 1, MAX_DETAILS)?;
    let place = read_string(bytes, pos, 0, MAX_FACT)?;
    let version = read_string(bytes, pos, 0, MAX_FACT)?;
    let platform = read_string(bytes, pos, 0, MAX_FACT)?;
    let length = read_u32(bytes, pos)? as usize;
    if length > MAX_PICTURE {
        return Err(CodecError::FieldLength);
    }
    let picture = bytes.get(*pos..*pos + length).ok_or(CodecError::Truncated)?.to_vec();
    *pos += length;
    if !picture_ok(&picture) {
        return Err(CodecError::FieldLength);
    }
    Ok(Feedback { kind, title, details, place, version, platform, picture })
}

/// Encode the frame answering `Feedback` request `id`. `FieldLength` for a text that is too long.
pub fn encode_answer(id: u32, answer: &Answer) -> Result<Vec<u8>, CodecError> {
    let (outcome, text) = match answer {
        Answer::Taken { number } => (0, number.as_str()),
        Answer::TooMany => (1, ""),
        Answer::Refused { why } => (2, why.as_str()),
        Answer::Unreachable => (3, ""),
    };
    let mut out = vec![FEEDBACK_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(outcome);
    write_str(&mut out, text, 0, MAX_ANSWER)?;
    Ok(out)
}

/// Decode exactly one feedback frame: its request id and the answer.
pub fn decode_answer(bytes: &[u8]) -> Result<(u32, Answer), CodecError> {
    match bytes.first() {
        None => return Err(CodecError::Truncated),
        Some(&FEEDBACK_TAG) => {}
        Some(other) => return Err(CodecError::BadKind(*other)),
    }
    let mut pos = 1;
    let id = read_u32(bytes, &mut pos)?;
    let [outcome] = read_array(bytes, &mut pos)?;
    let text = read_string(bytes, &mut pos, 0, MAX_ANSWER)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    let answer = match outcome {
        0 => Answer::Taken { number: text },
        1 => Answer::TooMany,
        2 => Answer::Refused { why: text },
        3 => Answer::Unreachable,
        other => return Err(CodecError::BadKind(other)),
    };
    Ok((id, answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;
    use crate::request::{Request, decode_request, encode_request};

    fn feedback(kind: Kind, picture: Vec<u8>) -> Feedback {
        Feedback {
            kind,
            title: "Calls drop".into(),
            details: "After a minute.\nEvery time.".into(),
            place: "Calls".into(),
            version: String::new(),
            platform: "linux".into(),
            picture,
        }
    }

    #[test]
    fn feedback_comes_back_as_sent_and_nothing_partial_longer_or_unknown_does() -> Result<(), CodecError> {
        let picture = [PNG, &[7; 40]].concat();
        let severities = [Severity::Little, Severity::Annoying, Severity::StopsMe, Severity::StopsAll];
        for kind in severities.map(Kind::Problem).into_iter().chain([Kind::Idea]) {
            let request = Request::Feedback(feedback(kind, if kind == Kind::Idea { Vec::new() } else { picture.clone() }));
            let mut bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_request(&bytes), Err(CodecError::TrailingBytes));
        }
        for answer in [Answer::Taken { number: "f-12".into() }, Answer::TooMany, Answer::Refused { why: "too long".into() }, Answer::Unreachable] {
            let mut bytes = encode_answer(7, &answer)?;
            assert_eq!(decode_answer(&bytes)?, (7, answer));
            assert!((0..bytes.len()).all(|end| decode_answer(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_answer(&bytes), Err(CodecError::TrailingBytes));
        }
        let mut unknown = encode_answer(7, &Answer::TooMany)?;
        unknown[5] = 4;
        assert_eq!(decode_answer(&unknown), Err(CodecError::BadKind(4)));
        Ok(())
    }

    #[test]
    fn the_longest_feedback_fits_a_frame_and_a_longer_one_or_another_kind_of_file_is_refused() -> Result<(), CodecError> {
        let mut longest = feedback(Kind::Idea, [PNG, &vec![0; MAX_PICTURE - PNG.len()]].concat());
        (longest.title, longest.details) = ("t".repeat(MAX_TITLE), "d".repeat(MAX_DETAILS));
        (longest.place, longest.version, longest.platform) = ("p".repeat(MAX_FACT), "v".repeat(MAX_FACT), "s".repeat(MAX_FACT));
        assert!(frame::encode(&encode_request(1, &Request::Feedback(longest.clone()))?).is_ok());

        let mut larger = longest.clone();
        larger.picture.push(0);
        let mut titled = longest.clone();
        titled.title.push('t');
        let untitled = Feedback { title: String::new(), ..longest.clone() };
        let other_file = Feedback { picture: b"MZ, a program".to_vec(), ..longest.clone() };
        for refused in [larger, titled, untitled, other_file] {
            assert_eq!(encode_request(1, &Request::Feedback(refused)), Err(CodecError::FieldLength));
        }
        // The same file from a client that does not look.
        let mut bytes = encode_request(1, &Request::Feedback(Feedback { picture: PNG.to_vec(), ..longest }))?;
        if let Some(last) = bytes.last_mut() {
            *last = 0;
        }
        assert_eq!(decode_request(&bytes), Err(CodecError::FieldLength));
        Ok(())
    }
}
