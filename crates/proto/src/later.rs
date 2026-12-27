//! A message the server sends later (task T487).
//!
//! Owns: such a message as it is handed in, a waiting one as its author reads it, what they can do with it, and the frame
//! that answers. Announced by `more::LATER`. Used by the server's connection and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8). Request `Later` (tag 85): `str room | u64 at_ms |
//! u8 importance (0 none) | u64 quoted (0 none) | str text | u8 n | n × 16 file`, answered `Ok { cursor: its number }`.
//! Request `Waiting` (tag 86): `u8 what | u64 number | u64 at_ms | str text`; what is 0 only read them, 1 take one back, 2
//! change its time and text; what an action has no use for is 0 and empty. Answered `Ok { cursor: 0 }` and one frame: `u8
//! tag (164) | u32 id | u8 n | n × waiting`, the first to be sent first. A waiting message is `u64 number | str room | u64
//! at_ms | u8 importance (0 none) | u8 quoting (0 or 1) | u8 files | u8 stopped (0 not) | str text`.

use crate::importance::Importance;
use crate::message::{CodecError, MAX_BODY, MAX_NAME};
use crate::request::{MAX_POST_FILES, read_array, read_bool, read_string, read_u32, read_u64, write_str};

/// The first byte of the frame that answers.
pub const WAITING_TAG: u8 = 164;
/// The most messages of one person that wait.
pub const MAX_WAITING: usize = 50;
/// How far ahead a message can be sent, in milliseconds: a year.
pub const MAX_AHEAD_MS: u64 = 366 * 24 * 60 * 60 * 1000;

/// A message to send at `at_ms`, as `Post`, `PostFiles`, `Quote` and `Marked` would send it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub room: String,
    pub at_ms: u64,
    pub importance: Option<Importance>,
    pub quoted: Option<u64>,
    pub text: String,
    pub files: Vec<[u8; 16]>,
}

/// Why a message was not sent at its time. It stays, and its author can change it or take it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Its author cannot write in the room any more.
    Room,
    /// A file of it is gone, or in another message.
    Files,
    /// Its author could not use the server.
    Person,
}

impl Stopped {
    pub fn code(self) -> u8 {
        match self {
            Self::Room => 1,
            Self::Files => 2,
            Self::Person => 3,
        }
    }

    pub fn from_code(code: u8) -> Result<Self, CodecError> {
        match code {
            1 => Ok(Self::Room),
            2 => Ok(Self::Files),
            3 => Ok(Self::Person),
            other => Err(CodecError::BadKind(other)),
        }
    }
}

/// What the author does with a waiting message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// It is not sent.
    Remove(u64),
    /// It says `text`, and is sent at `at_ms`. A time that has passed sends it now.
    Change { number: u64, at_ms: u64, text: String },
}

/// One waiting message. `Debug` never shows what it says.
#[derive(Clone, PartialEq, Eq)]
pub struct Waiting {
    pub number: u64,
    pub room: String,
    pub at_ms: u64,
    pub importance: Option<Importance>,
    pub quoting: bool,
    pub files: u8,
    pub stopped: Option<Stopped>,
    pub text: String,
}

impl std::fmt::Debug for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Waiting").field("number", &self.number).field("at_ms", &self.at_ms).field("stopped", &self.stopped).finish_non_exhaustive()
    }
}

/// `importance` as one byte, 0 for none.
pub fn importance_code(importance: Option<Importance>) -> u8 {
    importance.map_or(0, Importance::code)
}

pub fn importance_from(code: u8) -> Result<Option<Importance>, CodecError> {
    if code == 0 { Ok(None) } else { Importance::from_code(code).map(Some) }
}

pub(crate) fn write_draft(out: &mut Vec<u8>, draft: &Draft) -> Result<(), CodecError> {
    let count = u8::try_from(draft.files.len()).ok().filter(|count| usize::from(*count) <= MAX_POST_FILES).ok_or(CodecError::FieldLength)?;
    write_str(out, &draft.room, 1, MAX_NAME)?;
    out.extend_from_slice(&draft.at_ms.to_be_bytes());
    out.push(importance_code(draft.importance));
    out.extend_from_slice(&draft.quoted.unwrap_or(0).to_be_bytes());
    write_str(out, &draft.text, 0, MAX_BODY)?;
    out.push(count);
    out.extend(draft.files.iter().flatten());
    Ok(())
}

pub(crate) fn read_draft(bytes: &[u8], pos: &mut usize) -> Result<Draft, CodecError> {
    let room = read_string(bytes, pos, 1, MAX_NAME)?;
    let at_ms = read_u64(bytes, pos)?;
    let [importance] = read_array::<1>(bytes, pos)?;
    let importance = importance_from(importance)?;
    let quoted = Some(read_u64(bytes, pos)?).filter(|quoted| *quoted != 0);
    let text = read_string(bytes, pos, 0, MAX_BODY)?;
    let [count] = read_array::<1>(bytes, pos)?;
    if usize::from(count) > MAX_POST_FILES {
        return Err(CodecError::FieldLength);
    }
    let files = (0..count).map(|_| read_array::<16>(bytes, pos)).collect::<Result<_, _>>()?;
    Ok(Draft { room, at_ms, importance, quoted, text, files })
}

pub fn encode_waiting(id: u32, waiting: &[Waiting]) -> Result<Vec<u8>, CodecError> {
    let count = u8::try_from(waiting.len()).ok().filter(|count| usize::from(*count) <= MAX_WAITING).ok_or(CodecError::FieldLength)?;
    let mut out = vec![WAITING_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(count);
    for one in waiting {
        out.extend_from_slice(&one.number.to_be_bytes());
        write_str(&mut out, &one.room, 1, MAX_NAME)?;
        out.extend_from_slice(&one.at_ms.to_be_bytes());
        out.extend_from_slice(&[importance_code(one.importance), u8::from(one.quoting), one.files, one.stopped.map_or(0, Stopped::code)]);
        write_str(&mut out, &one.text, 0, MAX_BODY)?;
    }
    Ok(out)
}

pub fn decode_waiting(bytes: &[u8]) -> Result<(u32, Vec<Waiting>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != WAITING_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) > MAX_WAITING {
        return Err(CodecError::FieldLength);
    }
    let one = |_| {
        let number = read_u64(bytes, &mut pos)?;
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let at_ms = read_u64(bytes, &mut pos)?;
        let [importance] = read_array::<1>(bytes, &mut pos)?;
        let importance = importance_from(importance)?;
        let quoting = read_bool(bytes, &mut pos)?;
        let [files, stopped] = read_array::<2>(bytes, &mut pos)?;
        let stopped = if stopped == 0 { None } else { Some(Stopped::from_code(stopped)?) };
        let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
        Ok(Waiting { number, room, at_ms, importance, quoting, files, stopped, text })
    };
    let waiting = (0..count).map(one).collect::<Result<_, CodecError>>()?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, waiting))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Act, Draft, MAX_WAITING, Stopped, Waiting, decode_waiting, encode_waiting};
    use crate::importance::Importance;
    use crate::message::{CodecError, MAX_BODY, MAX_NAME};
    use crate::request::{Request, decode_request, encode_request};

    fn waiting(number: u64) -> Waiting {
        let importance = Some(Importance::Urgent);
        Waiting { number, room: "plans".into(), at_ms: 5, importance, quoting: true, files: 2, stopped: Some(Stopped::Files), text: "Words".into() }
    }

    #[test]
    fn a_frame_comes_back_and_a_damaged_one_does_not() {
        let list = vec![waiting(1), Waiting { importance: None, quoting: false, files: 0, stopped: None, ..waiting(2) }];
        let bytes = encode_waiting(9, &list).unwrap();
        assert_eq!(decode_waiting(&bytes), Ok((9, list)));
        (0..bytes.len()).for_each(|end| assert!(decode_waiting(&bytes[..end]).is_err(), "{end}"));
        assert_eq!(decode_waiting(&[bytes.as_slice(), &[0]].concat()), Err(CodecError::TrailingBytes));
        assert!(!format!("{:?}", waiting(1)).contains("Words"));
    }

    #[test]
    fn the_longest_list_fits_in_a_frame_and_a_longer_one_is_refused() {
        let longest = Waiting { room: "r".repeat(MAX_NAME), text: "w".repeat(MAX_BODY), ..waiting(1) };
        let mut bytes = encode_waiting(9, &vec![longest.clone(); MAX_WAITING]).unwrap();
        assert!(bytes.len() <= crate::frame::MAX_FRAME);
        assert_eq!(encode_waiting(9, &vec![longest.clone(); MAX_WAITING + 1]), Err(CodecError::FieldLength));
        // The number of messages is the sixth byte.
        bytes[5] += 1;
        bytes.extend_from_slice(&encode_waiting(9, &[longest]).unwrap()[6..]);
        assert_eq!(decode_waiting(&bytes), Err(CodecError::FieldLength));
    }

    #[test]
    fn a_request_comes_back() {
        let draft = Draft {
            room: "plans".into(),
            at_ms: 7,
            importance: Some(Importance::Important),
            quoted: Some(3),
            text: "Words".into(),
            files: vec![[1; 16], [2; 16]],
        };
        let plain = Draft { importance: None, quoted: None, files: Vec::new(), ..draft.clone() };
        let change = Act::Change { number: 4, at_ms: 8, text: "Other words".into() };
        let requests = [
            Request::Later { draft },
            Request::Later { draft: plain },
            Request::Waiting { act: None },
            Request::Waiting { act: Some(Act::Remove(4)) },
            Request::Waiting { act: Some(change) },
        ];
        for request in requests {
            let bytes = encode_request(9, &request).unwrap();
            assert_eq!(decode_request(&bytes), Ok((9, request)));
            (0..bytes.len()).for_each(|end| assert!(decode_request(&bytes[..end]).is_err(), "{end}"));
        }
    }
}
